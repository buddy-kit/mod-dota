//! Read-only projection of Buddy's current friend registry for Dota telemetry.
//! No private contact book, nickname, invitation or durable identity is opened.
use buddy_net::social::{Friend, Store};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub(super) fn host_store() -> Option<Store> {
    let root = std::env::var_os("BUDDY_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            directories::ProjectDirs::from("io", "Buddy", "Buddy")
                .map(|p| p.data_local_dir().join("platform-v1"))
        })?;
    let social = root.join("social");
    // Buddy, never Dota, must create and own the global profile. In particular
    // Store::friends can initialize a missing profile; don't call it first.
    if !social.join("profile-v1.json").is_file()
        || !social
            .join("authority")
            .join("party-identity.key")
            .is_file()
    {
        return None;
    }
    Some(Store::at(social))
}

fn routes(friends: BTreeMap<String, Friend>, local: &str) -> BTreeMap<String, (String, String)> {
    let mut peers = BTreeMap::new();
    let mut duplicates = BTreeSet::new();
    for (profile, friend) in friends {
        let Some(id) = friend.game_peers.get("dota2") else {
            continue;
        };
        let Ok(route) = buddy_net::canonical_id(id) else {
            continue;
        };
        if route == local {
            continue;
        }
        if peers
            .insert(route.clone(), (profile, friend.name))
            .is_some()
        {
            duplicates.insert(route);
        }
    }
    for id in duplicates {
        peers.remove(&id);
    }
    peers
}

pub(super) struct Book {
    pub id: String,
    pub name: String,
    pub profile_id: String,
    pub invisible: bool,
    pub friends: BTreeMap<String, String>,
    host_ids: BTreeMap<String, String>,
}
impl Book {
    pub fn new(id: String) -> Self {
        Self {
            id,
            name: String::new(),
            profile_id: String::new(),
            invisible: true,
            friends: Default::default(),
            host_ids: Default::default(),
        }
    }
    pub fn refresh(&mut self) {
        let Some(store) = host_store() else {
            self.friends.clear();
            self.host_ids.clear();
            self.name.clear();
            self.profile_id.clear();
            self.invisible = true;
            return;
        };
        // Register only the game endpoint; no friend mutation/identity rotation.
        let result = (|| {
            anyhow::ensure!(store.eligible()?, "Buddy profile not eligible");
            let profile = store.id()?;
            store.set_game_peer("dota2", &self.id)?;
            Ok::<_, anyhow::Error>((profile, store.friends()?))
        })();
        match result {
            Ok((profile, friends)) => {
                self.friends.clear();
                self.host_ids.clear();
                for (route, (host, name)) in routes(friends, &self.id) {
                    self.host_ids.insert(route.clone(), host);
                    self.friends.insert(route, name);
                }
                self.profile_id = profile;
                self.name = store.name();
                self.invisible = store.invisible();
            }
            Err(_) => {
                self.friends.clear();
                self.host_ids.clear();
                self.name.clear();
                self.profile_id.clear();
                self.invisible = true;
            }
        }
    }
    pub fn has_contact(&self, id: &str) -> bool {
        self.friends.contains_key(id)
    }
    pub fn nickname(&self, id: &str) -> String {
        self.friends.get(id).cloned().unwrap_or_default()
    }
    pub fn host_id(&self, id: &str) -> Option<&str> {
        self.host_ids.get(id).map(String::as_str)
    }
    #[cfg(test)]
    pub fn approve_fixture(&mut self, route: String, host: String, name: String) {
        self.host_ids.insert(route.clone(), host);
        self.friends.insert(route, name);
    }
}

#[test]
fn routes_use_only_unique_approved_host_game_endpoints() {
    let id = || iroh::SecretKey::generate().public().to_string();
    let local = id();
    let valid = id();
    let duplicated = id();
    let raven = id();
    let f = |name: &str, game: &str, id: &str| Friend {
        name: name.into(),
        game_peers: BTreeMap::from([(game.into(), id.into())]),
        avatar_digest: None,
        avatar_version: None,
    };
    let peers = routes(
        BTreeMap::from([
            ("1".into(), f("A", "dota2", &valid)),
            ("2".into(), f("B", "dota2", &duplicated)),
            ("3".into(), f("C", "dota2", &duplicated)),
            ("4".into(), f("D", "ravenswatch", &raven)),
            ("5".into(), f("E", "dota2", &local)),
            ("6".into(), f("F", "dota2", "invalid")),
        ]),
        &local,
    );
    assert_eq!(peers, BTreeMap::from([(valid, ("1".into(), "A".into()))]));
}
