//! What a server told the player long ago that no part of the world holds: the level it is in, the
//! tab list, teams, scores and bars. A viewer who joins later is told it again.
use super::Part;
use horizon_protocol::entity_data::Value;
use horizon_protocol::packets::play::{
    self, BossAction, BossEvent, Clientbound as C, PlayerInfo, SetScore, TeamParameters,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};

/// Tab list actions a viewer is told again: everything but the chat sessions (bit 2), whose chat
/// reaches it unsigned.
const ENTRY_ACTIONS: u8 = !2;

/// The next join's number; none is 0.
static WORLDS: AtomicU64 = AtomicU64::new(1);

/// One session's, kept from its packets as the game applies them.
#[derive(Default)]
pub struct SessionMirror {
    /// The join, its level kept at the one of the last respawn.
    login: Option<play::Login>,
    /// Which join it is, of all in this process: another one after a change of server.
    pub world: u64,
    /// How often the player was put into a level anew: its body has to be shown again.
    pub respawns: u32,
    /// How often the server said what the whole inventory is.
    pub inventories: u32,
    /// The tab list without its skins, which the game has.
    tab: HashMap<u128, PlayerInfo>,
    teams: BTreeMap<String, (Option<TeamParameters>, Vec<String>)>,
    objectives: BTreeMap<String, play::SetObjective>,
    displayed: BTreeMap<i32, String>,
    scores: BTreeMap<(String, String), SetScore>,
    bars: BTreeMap<u128, BossAction>,
    header: Option<play::TabList>,
    border: Option<play::InitializeBorder>,
    spawn: Option<play::SetDefaultSpawnPosition>,
    ticking: Option<play::TickingState>,
    difficulty: Option<play::ChangeDifficulty>,
    server: Option<play::ServerData>,
    filters: Option<play::PostEffects>,
    tags: Option<horizon_protocol::packets::configuration::UpdateTags>,
    /// The player's own entity data.
    own: Vec<(u8, i32, Value)>,
    /// The rest of what only the player is told, for a client that takes it over.
    commands: Option<play::Commands>,
    recipes: Option<horizon_protocol::packets::recipes::UpdateRecipes>,
    health: Option<play::SetHealth>,
    experience: Option<play::SetExperience>,
    /// Its permission level (`EntityEvent` 24 to 28).
    level: Option<play::EntityEvent>,
    attributes: BTreeMap<i32, play::AttributeSnapshot>,
    effects: BTreeMap<i32, play::UpdateMobEffect>,
    advancements: Vec<play::Advancement>,
    /// Each advancement's criteria, and when they were met.
    progress: BTreeMap<String, Vec<(String, Option<i64>)>>,
    /// What the locator bar points at.
    waypoints: Vec<play::TrackedWaypoint>,
    completions: Vec<String>,
    camera: Option<i32>,
    /// The window opened last (`OpenScreen` or `MountScreenOpen`), its data and its offers.
    menu: Option<C>,
    menu_data: BTreeMap<i16, i16>,
    offers: Option<play::MerchantOffers>,
}

impl SessionMirror {
    pub fn login(&self) -> Option<&play::Login> {
        self.login.as_ref()
    }

    pub fn experience(&self) -> Option<&play::SetExperience> {
        self.experience.as_ref()
    }

    /// The packets that open window `container` and say what is in it besides its slots.
    pub fn menu_packets(&self, container: i32) -> Vec<(Part, C)> {
        let menu = self.menu.as_ref().filter(|menu| match menu {
            C::OpenScreen(p) => p.container == container,
            C::MountScreenOpen(p) => p.container == container,
            _ => false,
        });
        let Some(menu) = menu else {
            return Vec::new();
        };
        let data = self.menu_data.iter().map(|(&id, &value)| {
            let data = play::ContainerSetData {
                container,
                id,
                value,
            };
            (Part::Data(id), C::ContainerSetData(data))
        });
        let offers = self.offers.iter().filter(|p| p.container == container);
        let offers = offers.map(|p| (Part::Offers, C::MerchantOffers(p.clone())));
        std::iter::once((Part::Menu, menu.clone()))
            .chain(data)
            .chain(offers)
            .collect()
    }

    /// The player's own entity data, as the server last said it.
    pub fn own_data(&self) -> &[(u8, i32, Value)] {
        &self.own
    }

    pub fn apply(&mut self, packet: &C) {
        match packet {
            // A connection's first packet, and after a change of server.
            C::Login(p) => {
                *self = Self {
                    login: Some(p.clone()),
                    world: WORLDS.fetch_add(1, Ordering::Relaxed),
                    respawns: self.respawns.wrapping_add(1),
                    inventories: self.inventories,
                    ..Self::default()
                };
            }
            C::Respawn(p) => {
                if let Some(login) = &mut self.login {
                    login.spawn = p.spawn.clone();
                }
                self.respawns = self.respawns.wrapping_add(1);
                // ClientboundRespawnPacket.KEEP_ENTITY_DATA.
                if p.keep & 2 == 0 {
                    self.own.clear();
                }
                // KEEP_ATTRIBUTE_MODIFIERS. The server says the effects again.
                if p.keep & 1 == 0 {
                    self.attributes.clear();
                }
                self.effects.clear();
            }
            C::SetEntityData(p) if self.is_player(p.id) => {
                for value in &p.values {
                    match self.own.iter_mut().find(|(index, ..)| *index == value.0) {
                        Some(held) => *held = value.clone(),
                        None => self.own.push(value.clone()),
                    }
                }
            }
            C::ContainerSetContent(p) if p.container == 0 => {
                self.inventories = self.inventories.wrapping_add(1);
            }
            C::OpenScreen(_) | C::MountScreenOpen(_) => {
                self.menu = Some(packet.clone());
                self.menu_data.clear();
                self.offers = None;
            }
            C::ContainerSetData(p) => {
                self.menu_data.insert(p.id, p.value);
            }
            C::MerchantOffers(p) => self.offers = Some(p.clone()),
            C::Commands(p) => self.commands = Some(p.clone()),
            C::UpdateRecipes(p) => self.recipes = Some(p.clone()),
            C::SetHealth(p) => self.health = Some(p.clone()),
            C::SetExperience(p) => self.experience = Some(p.clone()),
            C::EntityEvent(p) if self.is_player(p.id) && (24..=28).contains(&p.event) => {
                self.level = Some(p.clone());
            }
            C::UpdateAttributes(p) if self.is_player(p.id) => {
                for value in &p.values {
                    self.attributes.insert(value.attribute, value.clone());
                }
            }
            C::UpdateMobEffect(p) if self.is_player(p.id) => {
                self.effects.insert(p.effect, p.clone());
            }
            C::RemoveMobEffect(p) if self.is_player(p.id) => {
                self.effects.remove(&p.effect);
            }
            C::PlayerInfoUpdate(p) => self.tab_update(p),
            C::PlayerInfoRemove(p) => {
                for uuid in &p.uuids {
                    self.tab.remove(uuid);
                }
            }
            C::SetPlayerTeam(p) => self.team(p),
            C::SetObjective(p) => {
                if p.method == 1 {
                    self.objectives.remove(&p.name);
                    self.scores.retain(|(objective, _), _| *objective != p.name);
                    self.displayed.retain(|_, objective| *objective != p.name);
                } else {
                    self.objectives.insert(
                        p.name.clone(),
                        play::SetObjective {
                            method: 0,
                            ..p.clone()
                        },
                    );
                }
            }
            C::SetDisplayObjective(p) => {
                if p.objective.is_empty() {
                    self.displayed.remove(&p.slot);
                } else {
                    self.displayed.insert(p.slot, p.objective.clone());
                }
            }
            C::SetScore(p) => {
                self.scores
                    .insert((p.objective.clone(), p.owner.clone()), p.clone());
            }
            C::ResetScore(p) => match &p.objective {
                Some(objective) => {
                    self.scores.remove(&(objective.clone(), p.owner.clone()));
                }
                None => self.scores.retain(|(_, owner), _| *owner != p.owner),
            },
            C::BossEvent(p) => self.bar(p),
            C::TabList(p) => self.header = Some(p.clone()),
            C::InitializeBorder(p) => self.border = Some(p.clone()),
            C::SetBorderCenter(p) => {
                if let Some(border) = &mut self.border {
                    (border.center_x, border.center_z) = (p.x, p.z);
                }
            }
            C::SetBorderSize(p) => {
                if let Some(border) = &mut self.border {
                    (border.old_size, border.new_size, border.lerp_time) = (p.size, p.size, 0);
                }
            }
            C::SetBorderLerpSize(p) => {
                if let Some(border) = &mut self.border {
                    // Told again as already there: how far along it is isn't kept.
                    (border.old_size, border.new_size, border.lerp_time) =
                        (p.new_size, p.new_size, 0);
                }
            }
            C::SetDefaultSpawnPosition(p) => self.spawn = Some(p.clone()),
            C::TickingState(p) => self.ticking = Some(p.clone()),
            C::SetBorderWarningDelay(p) => {
                if let Some(border) = &mut self.border {
                    border.warning_time = p.delay;
                }
            }
            C::SetBorderWarningDistance(p) => {
                if let Some(border) = &mut self.border {
                    border.warning_blocks = p.blocks;
                }
            }
            C::ChangeDifficulty(p) => self.difficulty = Some(p.clone()),
            C::SetSimulationDistance(p) => {
                if let Some(login) = &mut self.login {
                    login.simulation_distance = p.distance;
                }
            }
            C::ServerData(p) => self.server = Some(p.clone()),
            C::PostEffects(p) => self.filters = Some(p.clone()),
            C::UpdateTags(p) => self.tags = Some(p.clone()),
            C::UpdateAdvancements(p) => self.advanced(p),
            C::TrackedWaypoint(p) => {
                use play::waypoint_operation::UNTRACK;
                let held = self.waypoints.iter().position(|w| w.id == p.id);
                match (held, p.operation) {
                    (Some(i), UNTRACK) => {
                        self.waypoints.remove(i);
                    }
                    (None, UNTRACK) => {}
                    (Some(i), _) => self.waypoints[i] = p.clone(),
                    (None, _) => self.waypoints.push(p.clone()),
                }
            }
            C::CustomChatCompletions(p) => {
                // Add, remove, set.
                if p.action == 2 {
                    self.completions.clear();
                }
                self.completions.retain(|held| !p.entries.contains(held));
                if p.action != 1 {
                    self.completions.extend(p.entries.iter().cloned());
                }
            }
            C::SetCamera(p) => {
                self.camera = Some(p.camera_id).filter(|camera| !self.is_player(*camera));
            }
            _ => {}
        }
    }

    fn advanced(&mut self, p: &play::UpdateAdvancements) {
        if p.reset {
            self.advancements.clear();
            self.progress.clear();
        }
        let gone = |id: &String| p.removed.contains(id) || p.added.iter().any(|a| a.id == *id);
        self.advancements.retain(|held| !gone(&held.id));
        self.progress.retain(|id, _| !p.removed.contains(id));
        self.advancements.extend(p.added.iter().cloned());
        self.progress.extend(p.progress.iter().cloned());
    }

    fn is_player(&self, entity: i32) -> bool {
        self.login.as_ref().is_some_and(|l| l.player_id == entity)
    }

    /// The player's attributes, such as its armor and most health.
    pub fn attributes_packet(&self) -> Option<C> {
        let id = self.login.as_ref()?.player_id;
        (!self.attributes.is_empty()).then(|| {
            C::UpdateAttributes(play::UpdateAttributes {
                id,
                values: self.attributes.values().cloned().collect(),
            })
        })
    }

    /// What only the player itself is told, for a client that takes it over.
    pub fn own_packets(&self) -> Vec<C> {
        let Some(id) = self.login.as_ref().map(|l| l.player_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        out.extend(self.level.clone().map(C::EntityEvent));
        out.extend(self.commands.clone().map(C::Commands));
        out.extend(self.recipes.clone().map(C::UpdateRecipes));
        if !self.own.is_empty() {
            out.push(C::SetEntityData(play::SetEntityData {
                id,
                values: self.own.clone(),
            }));
        }
        out.extend(self.attributes_packet());
        out.extend(self.effects.values().cloned().map(C::UpdateMobEffect));
        out.extend(self.experience.clone().map(C::SetExperience));
        out.extend(self.health.clone().map(C::SetHealth));
        if !self.advancements.is_empty() {
            out.push(C::UpdateAdvancements(play::UpdateAdvancements {
                reset: true,
                added: self.advancements.clone(),
                removed: Vec::new(),
                progress: self.progress.clone().into_iter().collect(),
                show: false,
            }));
        }
        out.extend(self.waypoints.iter().map(|waypoint| {
            C::TrackedWaypoint(play::TrackedWaypoint {
                operation: play::waypoint_operation::TRACK,
                ..waypoint.clone()
            })
        }));
        if !self.completions.is_empty() {
            out.push(C::CustomChatCompletions(play::CustomChatCompletions {
                action: 2,
                entries: self.completions.clone(),
            }));
        }
        out.extend(
            self.camera
                .map(|camera_id| C::SetCamera(play::SetCamera { camera_id })),
        );
        out
    }

    fn tab_update(&mut self, update: &play::PlayerInfoUpdate) {
        for entry in &update.entries {
            if update.actions & 1 != 0 {
                self.tab.entry(entry.uuid).or_insert_with(|| PlayerInfo {
                    uuid: entry.uuid,
                    name: entry.name.clone(),
                    ..PlayerInfo::default()
                });
            }
            // An update for someone who isn't listed changes nothing.
            let Some(held) = self.tab.get_mut(&entry.uuid) else {
                continue;
            };
            held.game_mode = entry.game_mode.or(held.game_mode);
            held.listed = entry.listed.or(held.listed);
            held.latency = entry.latency.or(held.latency);
            held.list_order = entry.list_order.or(held.list_order);
            held.show_hat = entry.show_hat.or(held.show_hat);
            if entry.display_name.is_some() {
                held.display_name.clone_from(&entry.display_name);
            }
        }
    }

    fn team(&mut self, p: &play::SetPlayerTeam) {
        // 0 add, 1 remove, 2 change, 3 players join, 4 players leave.
        match p.method {
            0 => {
                self.leave_teams(&p.players);
                self.teams
                    .insert(p.name.clone(), (p.parameters.clone(), p.players.clone()));
            }
            1 => {
                self.teams.remove(&p.name);
            }
            2 => {
                if let Some((parameters, _)) = self.teams.get_mut(&p.name) {
                    parameters.clone_from(&p.parameters);
                }
            }
            3 => {
                self.leave_teams(&p.players);
                if let Some((_, players)) = self.teams.get_mut(&p.name) {
                    players.extend(p.players.iter().cloned());
                }
            }
            4 => {
                if let Some((_, players)) = self.teams.get_mut(&p.name) {
                    players.retain(|player| !p.players.contains(player));
                }
            }
            _ => {}
        }
    }

    /// A player is in one team at most.
    fn leave_teams(&mut self, leaving: &[String]) {
        if leaving.is_empty() {
            return;
        }
        for (_, players) in self.teams.values_mut() {
            players.retain(|player| !leaving.contains(player));
        }
    }

    fn bar(&mut self, p: &BossEvent) {
        match &p.action {
            BossAction::Add { .. } => {
                self.bars.insert(p.id, p.action.clone());
            }
            BossAction::Remove => {
                self.bars.remove(&p.id);
            }
            change => {
                let Some(BossAction::Add {
                    name,
                    progress,
                    color,
                    overlay,
                    darken,
                    music,
                    fog,
                }) = self.bars.get_mut(&p.id)
                else {
                    return;
                };
                match change {
                    BossAction::UpdateProgress { progress: now } => *progress = *now,
                    BossAction::UpdateName { name: now } => name.clone_from(now),
                    BossAction::UpdateStyle {
                        color: c,
                        overlay: o,
                    } => (*color, *overlay) = (*c, *o),
                    BossAction::UpdateProperties {
                        darken: d,
                        music: m,
                        fog: f,
                    } => (*darken, *music, *fog) = (*d, *m, *f),
                    BossAction::Add { .. } | BossAction::Remove => {}
                }
            }
        }
    }

    /// The tab list, to come before the players it names. `skin` has a player's properties.
    pub fn tab_packet(
        &self,
        skin: impl Fn(u128) -> Vec<horizon_protocol::packets::login::Property>,
    ) -> C {
        let mut entries: Vec<PlayerInfo> = self
            .tab
            .values()
            .map(|held| PlayerInfo {
                properties: skin(held.uuid),
                ..held.clone()
            })
            .collect();
        entries.sort_by_key(|entry| entry.uuid);
        C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: ENTRY_ACTIONS,
            entries,
        })
    }

    /// The rest, in an order a client can take it.
    pub fn packets(&self) -> Vec<C> {
        let mut out = Vec::new();
        out.extend(self.border.clone().map(C::InitializeBorder));
        out.extend(self.spawn.clone().map(C::SetDefaultSpawnPosition));
        out.extend(self.ticking.clone().map(C::TickingState));
        out.extend(self.difficulty.clone().map(C::ChangeDifficulty));
        out.extend(self.server.clone().map(C::ServerData));
        out.extend(self.filters.clone().map(C::PostEffects));
        out.extend(self.tags.clone().map(C::UpdateTags));
        out.extend(self.header.clone().map(C::TabList));
        for (name, (parameters, players)) in &self.teams {
            out.push(C::SetPlayerTeam(play::SetPlayerTeam {
                name: name.clone(),
                method: 0,
                parameters: parameters.clone(),
                players: players.clone(),
            }));
        }
        out.extend(self.objectives.values().cloned().map(C::SetObjective));
        out.extend(self.scores.values().cloned().map(C::SetScore));
        for (slot, objective) in &self.displayed {
            out.push(C::SetDisplayObjective(play::SetDisplayObjective {
                slot: *slot,
                objective: objective.clone(),
            }));
        }
        for (id, action) in &self.bars {
            out.push(C::BossEvent(BossEvent {
                id: *id,
                action: action.clone(),
            }));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advancements_and_waypoints_are_told_as_they_are_now() {
        let mut mirror = SessionMirror::default();
        let advancement = |id: &str| play::Advancement {
            id: id.into(),
            parent: None,
            display: None,
            requirements: Vec::new(),
            telemetry: false,
            x: 0.0,
            y: 0.0,
        };
        let update = |added: &[&str], removed: &[&str], done: &[(&str, i64)]| {
            C::UpdateAdvancements(play::UpdateAdvancements {
                reset: false,
                added: added.iter().map(|id| advancement(id)).collect(),
                removed: removed.iter().map(|id| (*id).into()).collect(),
                progress: done
                    .iter()
                    .map(|(id, at)| ((*id).into(), vec![("got".into(), Some(*at))]))
                    .collect(),
                show: true,
            })
        };
        mirror.apply(&update(&["a", "b"], &[], &[("a", 1)]));
        mirror.apply(&update(&["c"], &["b"], &[("a", 2)]));
        let held: Vec<_> = mirror.advancements.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(held, ["a", "c"]);
        assert_eq!(mirror.progress["a"], [("got".to_owned(), Some(2))]);

        let point = |operation, x| {
            C::TrackedWaypoint(play::TrackedWaypoint {
                operation,
                id: play::WaypointId::Uuid(7),
                style: horizon_core::identifier::Identifier::parse("minecraft:default")
                    .expect("an identifier"),
                color: None,
                target: play::WaypointTarget::Block([x, 0, 0]),
            })
        };
        mirror.apply(&point(0, 1));
        mirror.apply(&point(2, 5));
        assert_eq!(
            mirror
                .waypoints
                .iter()
                .map(|w| &w.target)
                .collect::<Vec<_>>(),
            [&play::WaypointTarget::Block([5, 0, 0])]
        );
        mirror.apply(&point(1, 5));
        assert!(mirror.waypoints.is_empty());
    }
    use horizon_core::nbt::Tag;

    fn told_again(mirror: &SessionMirror) -> SessionMirror {
        let mut again = SessionMirror::default();
        again.apply(&mirror.tab_packet(|_| Vec::new()));
        for packet in mirror.packets() {
            again.apply(&packet);
        }
        again
    }

    fn info(uuid: u128, name: Option<&str>, latency: Option<i32>) -> PlayerInfo {
        PlayerInfo {
            uuid,
            name: name.map(str::to_owned),
            latency,
            ..PlayerInfo::default()
        }
    }

    #[test]
    fn the_tab_list_keeps_the_last_word_on_each_player() {
        let mut mirror = SessionMirror::default();
        let update =
            |actions, entries| C::PlayerInfoUpdate(play::PlayerInfoUpdate { actions, entries });
        mirror.apply(&update(
            1 | 16,
            vec![info(1, Some("A"), Some(5)), info(2, Some("B"), Some(6))],
        ));
        mirror.apply(&update(
            16,
            vec![info(1, None, Some(80)), info(9, None, Some(1))],
        ));
        mirror.apply(&C::PlayerInfoRemove(play::PlayerInfoRemove {
            uuids: vec![2],
        }));
        let again = told_again(&mirror);
        assert_eq!(again.tab.len(), 1);
        assert_eq!(again.tab[&1].name.as_deref(), Some("A"));
        assert_eq!(again.tab[&1].latency, Some(80));
    }

    #[test]
    fn a_player_moves_between_teams_and_a_bar_keeps_its_changes() {
        let mut mirror = SessionMirror::default();
        let team = |name: &str, method, players: &[&str]| {
            C::SetPlayerTeam(play::SetPlayerTeam {
                name: name.into(),
                method,
                parameters: (method == 0).then(|| TeamParameters {
                    display_name: Tag::String("t".into()),
                    prefix: Tag::String("p".into()),
                    suffix: Tag::String("s".into()),
                    name_tag_visibility: 0,
                    collision_rule: 0,
                    color: None,
                    options: 0,
                }),
                players: players.iter().map(|p| (*p).to_owned()).collect(),
            })
        };
        mirror.apply(&team("red", 0, &["A", "B"]));
        mirror.apply(&team("blue", 0, &[]));
        mirror.apply(&team("blue", 3, &["A"]));
        mirror.apply(&C::BossEvent(BossEvent {
            id: 7,
            action: BossAction::Add {
                name: Tag::String("bar".into()),
                progress: 1.0,
                color: 0,
                overlay: 0,
                darken: false,
                music: false,
                fog: false,
            },
        }));
        mirror.apply(&C::BossEvent(BossEvent {
            id: 7,
            action: BossAction::UpdateProgress { progress: 0.25 },
        }));
        let again = told_again(&mirror);
        assert_eq!(again.teams["red"].1, ["B"]);
        assert_eq!(again.teams["blue"].1, ["A"]);
        assert!(matches!(
            again.bars[&7],
            BossAction::Add { progress, .. } if progress == 0.25
        ));
    }
}
