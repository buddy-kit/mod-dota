use super::AppState;
use crate::model::{ReportDelivery, ReportDraft, ReportStatus, now_ms};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex as SyncMutex},
    io::{self, Write},
    time::Duration,
};
use tokio::sync::{Mutex, watch};

#[derive(Clone)]
pub(super) struct Reports {
    db: PathBuf,
    job: Arc<Mutex<()>>,
    active: Arc<SyncMutex<Option<(String, watch::Sender<bool>)>>>,
    view: watch::Sender<Option<ReportDelivery>>,
}

impl Reports {
    pub(super) fn new(dir: &Path) -> Self {
        let db = dir.join("report-outbox.sqlite3");
        let latest = if db.exists() {
            load_latest(&db).unwrap_or_else(|e| {
                eprintln!("Report outbox: {e:#}");
                None
            })
        } else {
            None
        };
        Self {
            db,
            job: Default::default(),
            active: Default::default(),
            view: watch::channel(latest).0,
        }
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<Option<ReportDelivery>> {
        self.view.subscribe()
    }

    pub(super) fn latest(&self) -> Option<ReportDelivery> {
        self.view.borrow().clone()
    }

    /// Cancel only the currently identified job; delayed commands cannot
    /// cancel a newer report. A verified receipt always wins a late cancel.
    pub(super) fn cancel(&self, id: &str) -> Result<()> {
        let active = self.active.lock().unwrap();
        if let Some((current, cancel)) = active.as_ref().filter(|(current, _)| current == id) {
            self.view.send_modify(|view| {
                if let Some(record) = view.as_mut().filter(|r| &r.draft.report_id == current) {
                    if matches!(record.status, ReportStatus::Preparing | ReportStatus::Sending) {
                        record.status = ReportStatus::Cancelling;
                    }
                }
            });
            cancel.send_replace(true);
        }
        Ok(())
    }

    pub(super) fn start(
        &self,
        app: AppState,
        draft: ReportDraft,
        destination: String,
    ) -> Result<()> {
        ensure!(
            uuid::Uuid::parse_str(&draft.report_id).is_ok(),
            "Invalid report ID"
        );
        ensure!(
            draft.match_id > 0 && draft.cursor.packet_id > 0,
            "A recorded snapshot is required"
        );
        ensure!(
            draft.comment.len() <= dk2b_report_types::MAX_COMMENT_BYTES,
            "Invalid report comment"
        );
        let target = dk2b_report_wire::ReportTarget::parse(&destination)?;
        let Ok(guard) = self.job.clone().try_lock_owned() else {
            ensure!(
                self.view
                    .borrow()
                    .as_ref()
                    .is_some_and(|v| v.draft == draft && v.endpoint == destination),
                "Another report is being sent"
            );
            return Ok(());
        };
        let mut delivery = ReportDelivery {
            draft,
            endpoint: destination,
            status: ReportStatus::Preparing,
            progress: None,
            waiting_since_ms: None,
            error: None,
        };
        let (cancel_tx, mut cancel) = watch::channel(false);
        *self.active.lock().unwrap() = Some((delivery.draft.report_id.clone(), cancel_tx));
        self.view.send_replace(Some(delivery.clone()));
        let service = self.clone();
        tokio::spawn(async move {
            let _guard = guard;
            let draft = delivery.draft.clone();
            let _ = app
                .blocking(move |s| {
                    crate::dev_notes::delivery(s.store.connection(), &draft, "sending")
                })
                .await;
            use futures_util::FutureExt;
            let outcome = std::panic::AssertUnwindSafe(service.transfer(&app, &delivery, target, &mut cancel))
                .catch_unwind()
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Report worker interrupted")));
            match outcome {
                Ok(()) => delivery.status = ReportStatus::Sent,
                Err(e) => {
                    let cancelled = *cancel.borrow();
                    delivery.status = if cancelled { ReportStatus::Cancelled } else { ReportStatus::Failed };
                    delivery.error = Some(if cancelled { CANCELLED.into() } else { format!("{e:#}") });
                    let db = service.db.clone();
                    let record = delivery.clone();
                    let _ = tokio::task::spawn_blocking(move || record_error(&db, &record)).await;
                }
            }
            let draft = delivery.draft.clone();
            let status = match delivery.status {
                ReportStatus::Sent => "sent",
                ReportStatus::Cancelled => "cancelled",
                _ => "failed",
            };
            let _ = app
                .blocking(move |s| crate::dev_notes::delivery(s.store.connection(), &draft, status))
                .await;
            *service.active.lock().unwrap() = None;
            service.view.send_replace(Some(delivery));
        });
        Ok(())
    }

    async fn transfer(
        &self,
        app: &AppState,
        delivery: &ReportDelivery,
        target: dk2b_report_wire::ReportTarget,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<()> {
        tokio::select! {
            result = app.team.flush(Some(delivery.draft.match_id)) => result?,
            _ = wait_cancel(cancel) => anyhow::bail!(CANCELLED),
        }
        check_cancel(cancel)?;
        let db = self.db.clone();
        let archive = app.dir.join("matches.sqlite3");
        let record = delivery.clone();
        let prep_cancel = cancel.clone();
        let bytes = tokio::task::spawn_blocking(move || {
            prepare(&db, &record, || {
                let draft = &record.draft;
                check_cancel(&prep_cancel)?;
                let report = crate::report_export::export_cancellable(
                    &archive,
                    draft.match_id,
                    draft.cursor,
                    &draft.report_id,
                    &draft.comment,
                    draft.include_chat,
                    &|| check_cancel(&prep_cancel),
                )?;
                encode_cancellable(&report, &prep_cancel)
            })
        })
        .await??;
        let Some(bytes) = bytes else { return Ok(()) };
        let _ = crate::store::report_size::record(&app.dir.join("matches.sqlite3"),delivery.draft.match_id,bytes.len());
        check_cancel(cancel)?;
        self.view.send_modify(|view| {
            if let Some(record) = view {
                if record.status != ReportStatus::Cancelling {
                    record.status = ReportStatus::Sending;
                }
                record.progress = Some((0, bytes.len()));
            }
        });
        let endpoint = tokio::select! {
            result = app.party.report_endpoint() => result?,
            _ = wait_cancel(cancel) => anyhow::bail!(CANCELLED),
        };
        check_cancel(cancel)?;
        let mut last_update = std::time::Instant::now();
        let upload = target
            .upload_profile_with_progress(&endpoint, &bytes, &delivery.draft.report_id, |sent| {
                if sent == bytes.len() || last_update.elapsed() >= Duration::from_millis(100) {
                    self.view.send_modify(|view| {
                        if let Some(record) = view {
                            record.progress = Some((sent, bytes.len()));
                            if sent == bytes.len() {
                                record.waiting_since_ms.get_or_insert_with(now_ms);
                            }
                        }
                    });
                    last_update = std::time::Instant::now();
                }
            });
        tokio::select! {
            biased;
            result = upload => result?,
            _ = wait_cancel(cancel) => anyhow::bail!(CANCELLED),
        }
        // Once a verified receipt arrives, finish durable acknowledgement even
        // if Cancel is pressed during the final local database write.
        let db = self.db.clone();
        let id = delivery.draft.report_id.clone();
        tokio::task::spawn_blocking(move || acknowledge(&db, &id)).await?
    }
}

const CANCELLED: &str = "Report cancelled locally. The server may already have received it.";

fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<()> {
    ensure!(!*cancel.borrow(), CANCELLED);
    Ok(())
}

async fn wait_cancel(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|value| *value).await;
}

/// Check between JSON chunks rather than keeping the UI hostage to a large
/// compression job. Same bounded GZIP/JSON format and compression level.
fn encode_cancellable(
    report: &dk2b_report_types::Report,
    cancel: &watch::Receiver<bool>,
) -> Result<Vec<u8>> {
    struct Writer<'a, W> {
        inner: W,
        cancel: &'a watch::Receiver<bool>,
    }
    impl<W: Write> Write for Writer<'_, W> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if *self.cancel.borrow() {
                return Err(io::Error::other(CANCELLED));
            }
            self.inner.write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }
    check_cancel(cancel)?;
    report.validate().map_err(anyhow::Error::msg)?;
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    let mut writer = io::BufWriter::with_capacity(64 * 1024, Writer { inner: encoder, cancel });
    serde_json::to_writer(&mut writer, report)?;
    let bytes = writer.into_inner().map_err(|error| error.into_error())?.inner.finish()?;
    check_cancel(cancel)?;
    ensure!(bytes.len() <= dk2b_report_wire::MAX_COMPRESSED, "Compressed report exceeds 96 MiB");
    Ok(bytes)
}

fn connection(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS outgoing(
            id TEXT PRIMARY KEY, endpoint TEXT NOT NULL, draft TEXT NOT NULL,
            payload BLOB, sent INTEGER NOT NULL DEFAULT 0, error TEXT, updated_ms INTEGER NOT NULL);")?;
    Ok(db)
}

fn load_latest(path: &Path) -> Result<Option<ReportDelivery>> {
    let db = connection(path)?;
    let row = db.query_row("SELECT draft,endpoint,sent,error FROM outgoing ORDER BY updated_ms DESC,rowid DESC LIMIT 1", [], |r|
        Ok((r.get::<_,String>(0)?,r.get(1)?,r.get::<_,bool>(2)?,r.get::<_,Option<String>>(3)?))).optional()?;
    row.map(|(json, endpoint, sent, error)| {
        Ok(ReportDelivery {
            draft: serde_json::from_str(&json)?,
            endpoint,
            progress: None,
            waiting_since_ms: None,
            status: if sent {
                ReportStatus::Sent
            } else if error.as_deref() == Some(CANCELLED) {
                ReportStatus::Cancelled
            } else {
                ReportStatus::Failed
            },
            error: if sent {
                None
            } else {
                error.or_else(|| Some("Report delivery interrupted".into()))
            },
        })
    })
    .transpose()
}

// Keep the exact wire bytes until acknowledged. Re-exporting a live recording
// after a lost receipt could submit a longer match under the same report ID.
fn prepare(
    path: &Path,
    record: &ReportDelivery,
    export: impl FnOnce() -> Result<Vec<u8>>,
) -> Result<Option<Vec<u8>>> {
    let db = connection(path)?;
    let id = &record.draft.report_id;
    let draft = serde_json::to_string(&record.draft)?;
    db.execute(
        "INSERT OR IGNORE INTO outgoing(id,draft,endpoint,updated_ms) VALUES(?1,?2,?3,?4)",
        params![id, draft, record.endpoint, now_ms()],
    )?;
    let (matches, sent, payload): (bool, bool, Option<Vec<u8>>) = db.query_row(
        "SELECT draft=?2 AND endpoint=?3,sent,payload FROM outgoing WHERE id=?1",
        params![id, draft, record.endpoint],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    ensure!(
        matches,
        "This report was prepared for another destination or with different contents"
    );
    if sent {
        return Ok(None);
    }
    if let Some(payload) = payload {
        db.execute("UPDATE outgoing SET error=NULL,updated_ms=?2 WHERE id=?1", params![id, now_ms()])?;
        return Ok(Some(payload));
    }
    let bytes = export()?;
    db.execute(
        "UPDATE outgoing SET payload=?2,error=NULL,updated_ms=?3 WHERE id=?1",
        params![id, bytes, now_ms()],
    )?;
    Ok(Some(bytes))
}

fn acknowledge(path: &Path, id: &str) -> Result<()> {
    let db = connection(path)?;
    ensure!(
        db.execute(
            "UPDATE outgoing SET sent=1,payload=NULL,error=NULL,updated_ms=?2 WHERE id=?1",
            params![id, now_ms()]
        )? == 1,
        "Missing outgoing report"
    );
    Ok(())
}

fn record_error(path: &Path, record: &ReportDelivery) -> Result<()> {
    let db = connection(path)?;
    if record.status == ReportStatus::Cancelled {
        // Cancellation may occur before preparation inserts an outbox row.
        db.execute("INSERT OR IGNORE INTO outgoing(id,draft,endpoint,updated_ms) VALUES(?1,?2,?3,?4)",
            params![record.draft.report_id,serde_json::to_string(&record.draft)?,record.endpoint,now_ms()])?;
    }
    db.execute("UPDATE outgoing SET error=?3,updated_ms=?4 WHERE id=?1 AND endpoint=?2 AND sent=0 AND draft=?5",
        params![record.draft.report_id,record.endpoint,record.error,now_ms(),serde_json::to_string(&record.draft)?])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ReviewCursor;

    fn cancel_fixture() -> ReportDelivery {
        ReportDelivery {
            draft: ReportDraft {
                report_id: uuid::Uuid::new_v4().to_string(),
                match_id: 2,
                cursor: ReviewCursor { packet_id: 1, requested_clock: Some(1.) },
                comment: String::new(),
                include_chat: false,
            },
            endpoint: "reviewer".into(),
            status: ReportStatus::Preparing,
            progress: None,
            waiting_since_ms: None,
            error: None,
        }
    }

    #[tokio::test]
    async fn cancel_wakes_pending_network_and_never_targets_another_report() {
        let dir = tempfile::tempdir().unwrap();
        let service = Reports::new(dir.path());
        let record = cancel_fixture();
        let (tx, mut rx) = watch::channel(false);
        *service.active.lock().unwrap() = Some((record.draft.report_id.clone(), tx));
        service.view.send_replace(Some(record.clone()));
        service.cancel("old-unrelated-id").unwrap();
        assert!(!*rx.borrow());
        let svc = service.clone();
        let id = record.draft.report_id.clone();
        tokio::spawn(async move { svc.cancel(&id).unwrap(); });
        tokio::time::timeout(Duration::from_secs(1), wait_cancel(&mut rx)).await.unwrap();
        assert!(check_cancel(&rx).is_err());
        assert_eq!(service.latest().unwrap().status, ReportStatus::Cancelling);
    }

    #[test]
    fn cancelled_outbox_survives_restart_and_preserves_exact_explicit_retry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report-outbox.sqlite3");
        let mut record = cancel_fixture();
        // Cancel even before archive preparation begins.
        record.status = ReportStatus::Cancelled;
        record.error = Some(CANCELLED.into());
        record_error(&path, &record).unwrap();
        assert_eq!(load_latest(&path).unwrap().unwrap().status, ReportStatus::Cancelled);
        let bytes = vec![7; 128];
        assert_eq!(prepare(&path, &record, || Ok(bytes.clone())).unwrap(), Some(bytes.clone()));
        record_error(&path, &record).unwrap();
        assert_eq!(load_latest(&path).unwrap().unwrap().status, ReportStatus::Cancelled);
        assert_eq!(prepare(&path, &record, || panic!("must keep exact bytes")).unwrap(), Some(bytes));
        acknowledge(&path, &record.draft.report_id).unwrap();
        record_error(&path, &record).unwrap(); // late cancel cannot undo receipt
        assert_eq!(load_latest(&path).unwrap().unwrap().status, ReportStatus::Sent);
    }

    #[test]
    fn same_exact_upload_survives_lost_receipt_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report-outbox.sqlite3");
        let mut record = ReportDelivery {
            draft: ReportDraft {
                report_id: uuid::Uuid::new_v4().to_string(),
                match_id: 2,
                cursor: ReviewCursor {
                    packet_id: 704,
                    requested_clock: Some(33.),
                },
                comment: "Why Blink?".into(),
                include_chat: false,
            },
            endpoint: "reviewer".into(),
            status: ReportStatus::Preparing,
            progress: None,
            waiting_since_ms: None,
            error: None,
        };
        let bytes = vec![1, 2, 3];
        assert_eq!(
            prepare(&path, &record, || Ok(bytes.clone()))
                .unwrap()
                .unwrap(),
            bytes
        );
        assert_eq!(
            load_latest(&path).unwrap().unwrap().status,
            ReportStatus::Failed
        );
        assert_eq!(
            prepare(&path, &record, || panic!("must not rebuild"))
                .unwrap()
                .unwrap(),
            bytes
        );
        acknowledge(&path, &record.draft.report_id).unwrap();
        assert!(
            prepare(&path, &record, || panic!("already delivered"))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            load_latest(&path).unwrap().unwrap().status,
            ReportStatus::Sent
        );
        record.draft.include_chat = true;
        assert!(prepare(&path, &record, || panic!("must not send modified report")).is_err());
    }
}
