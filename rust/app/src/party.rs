//! Dota-only game telemetry. Social identity, invitations, presence settings
//! and the friend roster belong exclusively to Buddy. This process advertises
//! a short-lived game transport route, never a persistent social identity.
mod state;
mod telemetry;
use self::state::{Book, host_store};
use crate::model::{NetworkGame, PartyPeer, PartySnapshot};
use crate::party_transport::{IncomingRequest, Transport, request_json};
use crate::team_state::TeamFrame;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};
pub use telemetry::TeamEvent;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

const PRESENT_FOR: Duration = Duration::from_secs(18);
const PROTOCOL: &[u8] = b"buddy/dota-live/1";

#[derive(Clone, Serialize, Deserialize)]
struct Frame {
    game: Option<NetworkGame>,
    match_stats: Option<NetworkGame>,
    scope: Option<telemetry::Scope>,
}
#[derive(Serialize, Deserialize)]
enum Call {
    Sync(Frame),
    Team(telemetry::Update),
}
#[derive(Serialize, Deserialize)]
enum Answer {
    Sync(Frame),
    Denied,
    Team(telemetry::Receipt),
}
#[derive(Clone)]
pub struct Party {
    endpoint: watch::Receiver<Option<iroh::Endpoint>>,
    state: watch::Receiver<PartySnapshot>,
    local_team: watch::Sender<telemetry::Observation>,
    stop: CancellationToken,
    stopped: watch::Receiver<bool>,
}
impl Party {
    pub fn start(_dir: PathBuf, stop: CancellationToken) -> (Self, mpsc::Receiver<TeamEvent>) {
        let (source, observations) = watch::channel(telemetry::Observation::default());
        let (view, state) = watch::channel(PartySnapshot::default());
        let (endpoint_tx, endpoint) = watch::channel(None);
        let (events, receiver) = mpsc::channel(32);
        let (finished, stopped) = watch::channel(false);
        let cancel = stop.clone();
        tokio::spawn(async move {
            loop {
                if cancel.is_cancelled() {
                    break;
                }
                let result = async {
                    // The SDK accepts a path for its transport key. A temporary
                    // directory isolates a disposable game route from both Buddy
                    // identities and every historical party database/key.
                    let route = tempfile::tempdir()?;
                    let (transport, incoming) = tokio::select! {
                        t=Transport::open_protocol(route.path(), PROTOCOL, "buddy-dota-live")=>t?,
                        _=cancel.cancelled()=>return Ok::<_,anyhow::Error>(()),
                    };
                    endpoint_tx.send_replace(Some(transport.endpoint()));
                    let mut actor = Actor::new(
                        transport,
                        view.clone(),
                        telemetry::TeamSync::new(observations.clone(), events.clone()),
                    );
                    let result = actor.run(incoming, &cancel).await;
                    actor.team.stop().await;
                    result
                }
                .await;
                endpoint_tx.send_replace(None);
                if cancel.is_cancelled() {
                    break;
                }
                if let Err(e) = result {
                    eprintln!("Dota game transport: {e:#}");
                }
                tokio::select! { _=cancel.cancelled()=>break, _=tokio::time::sleep(Duration::from_secs(5))=>{} }
            }
            finished.send_replace(true);
        });
        (
            Self {
                endpoint,
                state,
                local_team: source,
                stop,
                stopped,
            },
            receiver,
        )
    }
    pub fn set_local_game(
        &self,
        frame: Option<TeamFrame>,
        age: Duration,
        game: Option<NetworkGame>,
    ) {
        self.local_team
            .send_replace(telemetry::Observation::with_game(frame, age, game));
    }
    pub fn snapshot(&self) -> PartySnapshot {
        self.state.borrow().clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<PartySnapshot> {
        self.state.clone()
    }
    pub async fn report_endpoint(&self) -> Result<iroh::Endpoint> {
        ensure!(
            host_store().is_some(),
            "Open Buddy to configure your shared profile before uploading a report"
        );
        let mut receiver = self.endpoint.clone();
        let endpoint =
            tokio::time::timeout(Duration::from_secs(15), receiver.wait_for(Option::is_some))
                .await
                .context("Dota report transport unavailable")??
                .as_ref()
                .cloned()
                .context("Dota report transport stopped")?;
        Ok(endpoint)
    }
    pub fn activity(&self) {} // Game observations already maintain short-lived scopes.
    pub async fn shutdown(&self) {
        self.stop.cancel();
        let mut stopped = self.stopped.clone();
        let _ = tokio::time::timeout(Duration::from_secs(4), stopped.wait_for(|v| *v)).await;
    }
}
#[derive(Default)]
struct Route {
    due: Option<Instant>,
    started: Option<Instant>,
    seen: Option<Instant>,
    rtt: Option<u64>,
}
struct Actor {
    book: Book,
    transport: Transport,
    view: watch::Sender<PartySnapshot>,
    team: telemetry::TeamSync,
    routes: HashMap<String, Route>,
    remote_games: HashMap<String, (NetworkGame, Instant)>,
    opponents: HashMap<String, (NetworkGame, Instant)>,
    calls: JoinSet<(String, Result<Answer>)>,
    last_refresh: Option<Instant>,
}
impl Actor {
    fn new(
        transport: Transport,
        view: watch::Sender<PartySnapshot>,
        team: telemetry::TeamSync,
    ) -> Self {
        Self {
            book: Book::new(transport.local_id()),
            transport,
            view,
            team,
            routes: Default::default(),
            remote_games: Default::default(),
            opponents: Default::default(),
            calls: JoinSet::new(),
            last_refresh: None,
        }
    }
    fn refresh(&mut self, force: bool) {
        if !force
            && self
                .last_refresh
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.last_refresh = Some(Instant::now());
        self.book.refresh();
        self.routes.retain(|id, _| self.book.has_contact(id));
        self.remote_games.retain(|id, _| self.book.has_contact(id));
        self.opponents.retain(|id, _| self.book.has_contact(id));
    }
    fn frame_for(&self, peer: &str) -> Frame {
        Frame {
            game: (!self.book.invisible).then(|| self.team.game()).flatten(),
            match_stats: self
                .team
                .opposing_contact(peer)
                .then(|| self.team.game())
                .flatten(),
            scope: self.team.scope().cloned(),
        }
    }
    fn receive_frame(&mut self, peer: &str, frame: Frame) -> Result<()> {
        ensure!(self.book.has_contact(peer), "Unapproved Buddy game route");
        ensure!(
            frame
                .game
                .iter()
                .chain(&frame.match_stats)
                .all(NetworkGame::valid),
            "Invalid live game status"
        );
        self.team.negotiate_contact(&self.book, peer, frame.scope);
        match frame.game {
            Some(g) => {
                self.remote_games.insert(peer.into(), (g, Instant::now()));
            }
            None => {
                self.remote_games.remove(peer);
            }
        }
        match frame.match_stats.filter(|s| {
            Some(s.match_id.as_str()) == self.team.match_id() && self.team.opposing_contact(peer)
        }) {
            Some(g) => {
                self.opponents.insert(peer.into(), (g, Instant::now()));
            }
            None => {
                self.opponents.remove(peer);
            }
        }
        self.routes.entry(peer.into()).or_default().seen = Some(Instant::now());
        Ok(())
    }
    fn peer(&self, id: &str, name: &str) -> PartyPeer {
        let online = self
            .routes
            .get(id)
            .and_then(|r| r.seen)
            .is_some_and(|t| t.elapsed() < PRESENT_FOR);
        let game = online
            .then(|| {
                self.remote_games
                    .get(id)
                    .filter(|(_, t)| t.elapsed() < PRESENT_FOR)
                    .map(|(g, _)| g.clone())
            })
            .flatten();
        PartyPeer {
            endpoint_id: self.book.host_id(id).unwrap_or_default().into(),
            nickname: name.into(),
            online,
            game,
            ..Default::default()
        }
    }
    fn publish(&self) {
        let peers: Vec<_> = self
            .book
            .friends
            .iter()
            .map(|(id, name)| self.peer(id, name))
            .collect();
        let match_members = peers
            .iter()
            .filter(|p| {
                p.online
                    && p.game
                        .as_ref()
                        .is_some_and(|g| Some(g.match_id.as_str()) == self.team.match_id())
            })
            .cloned()
            .collect();
        let opponent_stats = self
            .opponents
            .iter()
            .filter_map(|(id, (g, t))| {
                (self.book.has_contact(id)
                    && t.elapsed() < PRESENT_FOR
                    && Some(g.match_id.as_str()) == self.team.match_id()
                    && self.team.opposing_contact(id))
                .then(|| g.clone())
            })
            .collect();
        let sync_ms = self
            .routes
            .iter()
            .filter_map(|(id, r)| {
                r.rtt
                    .and_then(|ms| self.book.host_id(id).map(|host| (host.to_owned(), ms)))
            })
            .collect::<BTreeMap<_, _>>();
        let next = PartySnapshot {
            endpoint_id: self.book.profile_id.clone(),
            nickname: self.book.name.clone(),
            local_game: self.team.game(),
            contacts: peers,
            match_members,
            opponent_stats,
            sync_ms,
            ..Default::default()
        };
        self.view.send_if_modified(|old| {
            if *old == next {
                false
            } else {
                *old = next;
                true
            }
        });
    }
    fn pump(&mut self) {
        let ids = self.book.friends.keys().cloned().collect::<Vec<_>>();
        let now = Instant::now();
        for id in ids {
            if self.calls.len() >= 4 {
                break;
            }
            let r = self.routes.entry(id.clone()).or_default();
            if r.started.is_some() || r.due.is_some_and(|t| t > now) {
                continue;
            }
            r.started = Some(now);
            let transport = self.transport.clone();
            let call = Call::Sync(self.frame_for(&id));
            self.calls.spawn(async move {
                let result = request_json(&transport, &id, &call).await;
                (id, result)
            });
        }
    }
    fn finish(&mut self, id: String, result: Result<Answer>) {
        self.refresh(true);
        if !self.book.has_contact(&id) {
            return;
        }
        let r = self.routes.entry(id.clone()).or_default();
        let started = r.started.take();
        r.due = Some(Instant::now() + Duration::from_secs(if result.is_ok() { 2 } else { 7 }));
        if let Ok(Answer::Sync(frame)) = result {
            if self.receive_frame(&id, frame).is_ok() {
                self.routes.entry(id).or_default().rtt =
                    started.map(|t| t.elapsed().as_millis() as u64);
            }
        }
    }
    fn receive(&mut self, incoming: IncomingRequest) {
        self.refresh(true);
        let IncomingRequest { peer, bytes, reply } = incoming;
        let answer = if !self.book.has_contact(&peer) {
            Answer::Denied
        } else {
            match serde_json::from_slice::<Call>(&bytes) {
                Ok(Call::Sync(frame)) => {
                    if self.receive_frame(&peer, frame).is_ok() {
                        Answer::Sync(self.frame_for(&peer))
                    } else {
                        Answer::Denied
                    }
                }
                Ok(Call::Team(update)) => Answer::Team(self.team.receive(&self.book, peer, update)),
                _ => Answer::Denied,
            }
        };
        if let Ok(bytes) = serde_json::to_vec(&answer) {
            let _ = reply.send(bytes);
        }
    }
    async fn run(
        &mut self,
        mut inbound: mpsc::Receiver<IncomingRequest>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let mut tick = tokio::time::interval(Duration::from_millis(350));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut links = self.transport.connections();
        self.team.observe();
        loop {
            self.refresh(false);
            self.team.pump(&self.book, &self.transport);
            self.pump();
            self.publish();
            while !self.team.pending.is_empty() {
                let permit = tokio::select! {_=cancel.cancelled()=>return Ok(()),p=self.team.events.reserve()=>p.context("Team state consumer stopped")?};
                if let Some(event) = self.team.pending.pop_front() {
                    permit.send(event);
                }
            }
            tokio::select! {
                _=cancel.cancelled()=>return Ok(()),
                _=tick.tick()=>{self.team.expire();}
                Ok(())=self.team.source.changed()=>{self.team.observe();}
                Ok(())=links.changed()=>{self.team.connections(&links.borrow_and_update());}
                Some(Ok(delivered))=self.team.calls.join_next(),if !self.team.calls.is_empty()=>{self.team.complete(delivered);}
                Some(Ok((id,result)))=self.calls.join_next(),if !self.calls.is_empty()=>{self.finish(id,result);}
                Some(req)=inbound.recv()=>{self.receive(req);}
            }
        }
    }
}
