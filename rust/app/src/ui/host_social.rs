//! Read-only host social profile. This deliberately does not modify PartyBook,
//! authorize telemetry, or invent a Dota participant when the host friend has
//! not advertised a Dota endpoint.
use buddy_net::social::{Friend, Store};
use eframe::egui;
use std::{
    collections::BTreeMap,
    sync::mpsc,
    time::{Duration, Instant},
};

const GAME: &str = "dota2";
const PERIOD: Duration = Duration::from_secs(2);
type Names = BTreeMap<String, String>;

#[derive(Default)]
pub(super) struct HostSocial {
    names: Names,
    local_name: Option<String>,
    registered: Option<String>,
    next: Option<Instant>,
    pending: Option<mpsc::Receiver<anyhow::Result<(String, String, Names)>>>,
}

fn game_names(friends: BTreeMap<String, Friend>) -> Names {
    let mut names = Names::new();
    let mut duplicates = std::collections::BTreeSet::new();
    for friend in friends.into_values() {
        if let Some(id) = friend.game_peers.get(GAME) {
            if names.insert(id.clone(), friend.name).is_some() {
                duplicates.insert(id.clone());
            }
        }
    }
    // Ambiguous mappings are not reliable enough even for a display label.
    for id in duplicates {
        names.remove(&id);
    }
    names
}

impl HostSocial {
    pub(super) fn name(&self, id: &str) -> Option<&str> {
        self.names.get(id).map(String::as_str)
    }

    pub(super) fn local_name(&self) -> Option<&str> {
        self.local_name.as_deref()
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context, endpoint: &str) {
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(Ok((id, local_name, names))) => {
                    self.registered = Some(id);
                    self.local_name = Some(local_name);
                    self.names = names;
                }
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.registered = None;
                    self.local_name = None;
                    self.names.clear();
                }
                Err(mpsc::TryRecvError::Empty) => return,
            }
            self.pending = None;
        }
        if endpoint.is_empty() || self.next.is_some_and(|next| Instant::now() < next) {
            return;
        }
        self.next = Some(Instant::now() + PERIOD);
        let endpoint = endpoint.to_owned();
        let register = self.registered.as_deref() != Some(endpoint.as_str());
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let result = (|| {
                let store = Store::current()?;
                if register {
                    store.set_game_peer(GAME, &endpoint)?;
                }
                // This is the shared profile nickname, not a private-device label.
                Ok((endpoint, store.name(), game_names(store.friends()?)))
            })();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
}

#[test]
fn host_friend_display_never_guesses_game_identity_or_grants_contacts() {
    let names = game_names(BTreeMap::from([
        (
            "host-a".into(),
            Friend {
                name: "Mira".into(),
                game_peers: BTreeMap::from([("dota2".into(), "dota-a".into())]),
                ..Default::default()
            },
        ),
        (
            "host-b".into(),
            Friend {
                name: "Raven".into(),
                game_peers: BTreeMap::from([("ravenswatch".into(), "raven-b".into())]),
                ..Default::default()
            },
        ),
        (
            "host-c".into(),
            Friend {
                name: "Duplicate 1".into(),
                game_peers: BTreeMap::from([("dota2".into(), "dota-duplicate".into())]),
                ..Default::default()
            },
        ),
        (
            "host-d".into(),
            Friend {
                name: "Duplicate 2".into(),
                game_peers: BTreeMap::from([("dota2".into(), "dota-duplicate".into())]),
                ..Default::default()
            },
        ),
    ]));
    assert_eq!(names, BTreeMap::from([("dota-a".into(), "Mira".into())]));
}
