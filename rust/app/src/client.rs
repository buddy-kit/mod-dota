use crate::{config::Config, model::*};
use anyhow::{Context, Result};
use std::{
    collections::VecDeque,
    net::TcpStream,
    path::Path,
    sync::{Arc, Mutex, OnceLock, mpsc::Receiver},
    thread,
    time::{Duration, Instant},
};
use tungstenite::{Message, client::IntoClientRequest};

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum FastUpdate {
    TeamUpdate(TeamUpdate),
    LiveUpdate(Box<LiveUpdate>),
}

pub fn connect(config: &Config) -> Result<tungstenite::WebSocket<TcpStream>> {
    let stream = TcpStream::connect_timeout(
        &format!("127.0.0.1:{}", config.port).parse()?,
        Duration::from_secs(1),
    )?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut request = format!("ws://127.0.0.1:{}/api/ws", config.port).into_client_request()?;
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {}", config.token).parse()?);
    let (mut ws, _) =
        tungstenite::client(request, stream).context("Daemon websocket handshake failed")?;
    ws.get_mut()
        .set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok(ws)
}

fn selection(command: &ClientCommand) -> Option<MatchSelection> {
    match command {
        ClientCommand::SelectMatch(id) => Some(MatchSelection {
            id: *id,
            clock: None,
        }),
        ClientCommand::SeekMatch {
            match_id,
            clock_seconds,
        } => Some(MatchSelection {
            id: *match_id,
            clock: Some(*clock_seconds),
        }),
        _ => None,
    }
}
fn enqueue(queue: &mut VecDeque<ClientCommand>, command: ClientCommand, waiting: bool) {
    // Refresh carries no side effects; any pending command produces a full
    // snapshot. Never let periodic refresh separate two scrubbing updates.
    if matches!(command, ClientCommand::Refresh) && (waiting || !queue.is_empty()) {
        return;
    }
    if selection(&command).is_some() {
        while queue
            .back()
            .is_some_and(|last| selection(last).is_some() || matches!(last, ClientCommand::Refresh))
        {
            queue.pop_back();
        }
    }
    queue.push_back(command);
}
#[derive(Default)]
struct SeekGate {
    inflight: Option<(MatchSelection, Instant)>,
}
impl SeekGate {
    fn sent(&mut self, point: MatchSelection) {
        self.inflight = Some((point, Instant::now()));
    }
    fn awaiting(&self) -> bool {
        self.inflight.is_some()
    }
    fn next(&self, queue: &mut VecDeque<ClientCommand>) -> Option<ClientCommand> {
        if self.awaiting() && queue.front().is_some_and(|cmd| selection(cmd).is_some()) {
            return None;
        }
        queue.pop_front()
    }
    fn observe(&mut self, snapshot: &UiSnapshot) {
        if self.inflight.is_some_and(|(point, _)| {
            snapshot.selected.as_ref().is_some_and(|detail| {
                point.id == detail.summary.id && point.clock == detail.requested_clock
            }) || snapshot.error.is_some()
        }) {
            self.inflight = None;
        }
    }
    fn expired(&self) -> bool {
        self.inflight
            .is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(30))
    }
}

pub fn start(
    config: Config,
    commands: Receiver<ClientCommand>,
    updates: UiInbox,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut selected: Option<MatchSelection> = None;
        let mut replay: Option<ClientCommand> = None;
        let mut overlay_tasks: Option<ClientCommand> = None;
        let mut pending = std::collections::VecDeque::new();
        loop {
            let mut socket = match connect(&config) {
                Ok(ws) => ws,
                Err(e) => {
                    let message = format!("Daemon disconnected: {e}");
                    updates.publish(UiSnapshot {
                        error: Some(message.clone()),
                        health: Health {
                            message,
                            ..Default::default()
                        },
                        ..Default::default()
                    });
                    match commands.recv_timeout(Duration::from_secs(1)) {
                        Ok(ClientCommand::Shutdown)
                        | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                        Ok(ClientCommand::Refresh) => continue,
                        Ok(command) => {
                            enqueue(&mut pending, command, false);
                            continue;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    }
                }
            };
            if send(&mut socket, &ClientCommand::SubscribeTeamUpdates).is_err() {
                continue;
            }
            if let Some(tasks) = &overlay_tasks {
                if send(&mut socket, tasks).is_err() {
                    continue;
                }
            }
            let mut gate = SeekGate::default();
            while let Ok(command) = commands.try_recv() {
                enqueue(&mut pending, command, false);
            }
            if let Some(selection) = selected
                && !pending
                    .iter()
                    .any(|command| crate::client::selection(command).is_some())
            {
                if send(&mut socket, &selection.command()).is_err() {
                    continue;
                }
                gate.sent(selection);
            }
            if let Some(command) = &replay {
                let _ = send(&mut socket, command);
            }
            let mut refresh = Instant::now() - Duration::from_secs(2);
            'connected: loop {
                // Drain before sending, so a burst contributes only its latest
                // cursor. Keep destructive/settings/chat commands in order.
                loop {
                    match commands.try_recv() {
                        Ok(command) => enqueue(&mut pending, command, gate.awaiting()),
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                    }
                }
                while let Some(command) = gate.next(&mut pending) {
                    if matches!(command, ClientCommand::SetOverlayTasks(_)) {
                        overlay_tasks = Some(command.clone());
                    }
                    if matches!(command, ClientCommand::SimulateOverlay { .. }) {
                        replay = Some(command.clone());
                    }
                    let point = selection(&command);
                    let exit = matches!(command, ClientCommand::Shutdown);
                    if send(&mut socket, &command).is_err() {
                        pending.push_front(command);
                        break 'connected;
                    }
                    if let Some(point) = point {
                        selected = Some(point);
                        gate.sent(point);
                    }
                    if exit {
                        return;
                    }
                }
                if gate.expired() {
                    break 'connected;
                }
                if !gate.awaiting()
                    && pending.is_empty()
                    && refresh.elapsed() > Duration::from_secs(1)
                {
                    if send(&mut socket, &ClientCommand::Refresh).is_err() {
                        break;
                    }
                    refresh = Instant::now();
                }
                match socket.read() {
                    Ok(Message::Text(text)) => match serde_json::from_str::<FastUpdate>(&text) {
                        Ok(FastUpdate::TeamUpdate(update)) => updates.team(update),
                        Ok(FastUpdate::LiveUpdate(update)) => updates.live(*update),
                        Err(_) => {
                            if let Ok(snapshot) = serde_json::from_str::<UiSnapshot>(&text) {
                                gate.observe(&snapshot);
                                updates.publish(snapshot);
                            }
                        }
                    },
                    Ok(Message::Close(_)) => break,
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(e))
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
            }
        }
    })
}

#[derive(Default)]
pub struct PendingUi {
    pub snapshot: Option<UiSnapshot>,
    pub team: Option<TeamUpdate>,
    pub live: Option<LiveUpdate>,
}

/// A hidden or busy window only needs the newest state. Commands and their errors
/// are handled separately from coalescible party updates.
#[derive(Clone, Default)]
pub struct UiInbox {
    pending: Arc<Mutex<PendingUi>>,
    context: Arc<OnceLock<eframe::egui::Context>>,
}

impl UiInbox {
    pub fn attach(&self, ctx: &eframe::egui::Context) {
        let _ = self.context.set(ctx.clone());
    }

    fn wake(&self) {
        if let Some(ctx) = self.context.get() {
            ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
            #[cfg(windows)]
            crate::native_overlay::root_wake::wake_for_hud();
        }
    }

    #[cfg(test)]
    pub(crate) fn test_publish(&self, snapshot: UiSnapshot) {
        self.publish(snapshot);
    }
    fn publish(&self, mut snapshot: UiSnapshot) {
        let mut pending = self.pending.lock().unwrap();
        snapshot.ai_settings_saved |= pending
            .snapshot
            .as_ref()
            .is_some_and(|s| s.ai_settings_saved);
        if snapshot.error.is_none() {
            snapshot.error = pending.snapshot.as_mut().and_then(|s| s.error.take());
        }
        pending.snapshot = Some(snapshot);
        pending.team = None;
        pending.live = None;
        drop(pending);
        self.wake();
    }

    fn team(&self, update: TeamUpdate) {
        self.pending.lock().unwrap().team = Some(update);
        self.wake();
    }

    fn live(&self, update: LiveUpdate) {
        self.pending.lock().unwrap().live = Some(update);
        self.wake();
    }

    pub fn take(&self) -> PendingUi {
        std::mem::take(&mut *self.pending.lock().unwrap())
    }
}

fn send(socket: &mut tungstenite::WebSocket<TcpStream>, command: &ClientCommand) -> Result<()> {
    socket.send(Message::Text(serde_json::to_string(command)?.into()))?;
    Ok(())
}

pub fn ensure_daemon(dir: &Path, config: &Config) -> Result<()> {
    if connect(config).is_ok() {
        return Ok(());
    }
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command.arg("--daemon").arg("--data-dir").arg(dir);
    // Opening another game only needs the shared profile, contacts and AI.
    if std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .windows(2)
        .any(|p| p[0] == "--game" && p[1] != "dota2")
    {
        command.arg("--defer-dota");
    }
    command.stdin(std::process::Stdio::null());
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("daemon.log"))?;
    command.stdout(log.try_clone()?).stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().context("Cannot start daemon process")?;
    for _ in 0..80 {
        if connect(config).is_ok() {
            return Ok(());
        }
        if let Some(code) = child.try_wait()? {
            anyhow::bail!(
                "Daemon exited with {code}; see {}",
                dir.join("daemon.log").display()
            );
        }
        thread::sleep(Duration::from_millis(100));
    }
    anyhow::bail!(
        "Daemon startup timed out; see {}",
        dir.join("daemon.log").display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn busy_gui_keeps_latest_team_push_and_full_snapshot_in_wire_order() {
        let inbox = UiInbox::default();
        inbox.publish(UiSnapshot::default());
        for id in 1..100 {
            inbox.team(TeamUpdate {
                match_id: Some(id),
                teammates: Vec::new(),
            });
        }
        let batch = inbox.take();
        assert!(batch.snapshot.is_some());
        assert_eq!(batch.team.unwrap().match_id, Some(99));
        inbox.team(TeamUpdate::default());
        inbox.publish(UiSnapshot::default());
        assert!(inbox.take().team.is_none());
    }
}

#[cfg(test)]
mod seek_tests {
    use super::*;
    #[test]
    fn burst_keeps_final_cursor_and_never_sends_second_before_reply() {
        let mut q = VecDeque::new();
        let mut gate = SeekGate::default();
        for i in 0..1000 {
            enqueue(
                &mut q,
                MatchSelection {
                    id: 7,
                    clock: Some(i as f64),
                }
                .command(),
                false,
            );
            enqueue(&mut q, ClientCommand::Refresh, false);
        }
        assert_eq!(q.len(), 1);
        let first = selection(&gate.next(&mut q).unwrap()).unwrap();
        assert_eq!(first.clock, Some(999.));
        gate.sent(first);
        for i in 1000..2000 {
            enqueue(
                &mut q,
                MatchSelection {
                    id: 7,
                    clock: Some(i as f64),
                }
                .command(),
                true,
            );
            enqueue(&mut q, ClientCommand::Refresh, true);
        }
        assert!(gate.next(&mut q).is_none());
        gate.observe(&UiSnapshot::default());
        assert!(gate.next(&mut q).is_none());
        let detail:MatchDetail=serde_json::from_value(serde_json::json!({"summary":{"id":7,"dota_match_id":"fixture","hero":"","mode":"","result":"","first_seen":0,"last_seen":0,"packets":1},"latest":{},"requested_clock":999.})).unwrap();
        let ack = UiSnapshot {
            selected: Some(detail),
            ..Default::default()
        };
        gate.observe(&ack);
        assert_eq!(
            selection(&gate.next(&mut q).unwrap()).unwrap().clock,
            Some(1999.)
        );
        assert!(q.is_empty());
    }
    #[test]
    fn non_seek_commands_are_ordering_barriers_and_never_dropped() {
        let mut q = VecDeque::new();
        enqueue(
            &mut q,
            MatchSelection {
                id: 1,
                clock: Some(1.),
            }
            .command(),
            false,
        );
        enqueue(&mut q, ClientCommand::SetRecording(false), false);
        enqueue(
            &mut q,
            MatchSelection {
                id: 1,
                clock: Some(2.),
            }
            .command(),
            false,
        );
        enqueue(
            &mut q,
            MatchSelection { id: 2, clock: None }.command(),
            false,
        );
        assert_eq!(q.len(), 3);
        assert_eq!(selection(&q.pop_front().unwrap()).unwrap().clock, Some(1.));
        assert!(matches!(
            q.pop_front(),
            Some(ClientCommand::SetRecording(false))
        ));
        assert_eq!(selection(&q.pop_front().unwrap()).unwrap().id, 2);
    }
}
