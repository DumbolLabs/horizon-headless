//! What the player has on its own screen, for the viewers that look through its eyes: its
//! inventory, the window or dialog that is open, and its chat. The server never says most of it: a
//! click it agrees with gets no answer.
use super::*;
use horizon_client::takeover::{self, OwnScreen, Part};

/// How long a line the player sent without a chat screen stays in one, in ticks.
const TYPED_FOR: u32 = 30;

#[derive(Default)]
pub(super) struct Watched {
    screen: Arc<takeover::Screen>,
    /// The stacks in it: only one that changed is written again.
    stacks: HashMap<Part, Option<ItemStack>>,
    typed: Option<(String, u32)>,
}

impl Game<'_> {
    /// The player sent a chat line or a command. A job's bot has no chat screen open for it: the
    /// viewers see one with the line in it for a moment.
    pub(super) fn viewers_see_typed(&mut self, line: &str) {
        if let Some(r) = self.remote.as_mut().filter(|r| r.watched()) {
            r.viewers.screen.typed = Some((line.to_owned(), TYPED_FOR));
        }
    }

    /// The player's screen now: the same `Arc` as long as nothing on it changes.
    pub(super) fn screen_shown(&mut self) -> Option<Arc<takeover::Screen>> {
        let r = self.remote.as_mut().filter(|r| r.watched())?;
        let mut watched = std::mem::take(&mut r.viewers.screen);
        let now = self.screen_parts(&mut watched);
        if *watched.screen != now {
            watched.screen = Arc::new(now);
        }
        let screen = watched.screen.clone();
        self.remote.as_mut()?.viewers.screen = watched;
        Some(screen)
    }

    fn screen_parts(&self, watched: &mut Watched) -> takeover::Screen {
        let mut out = takeover::Screen::new();
        let Some(r) = self.remote.as_ref() else {
            return out;
        };
        let mut put = |part: Part, packet: C| {
            if let Some(packet) = takeover::encoded(&packet) {
                out.insert(part, packet);
            }
        };
        let (health, food, saturation) = r.health;
        put(
            Part::Health,
            C::SetHealth(play::SetHealth {
                // At none, the viewer's own client would take itself for dead.
                health: health.max(0.1),
                food,
                saturation,
            }),
        );
        if let Some(experience) = r.viewers.mirror.experience() {
            put(Part::Experience, C::SetExperience(experience.clone()));
        }
        let slot = self.selected as i32;
        put(Part::Held, C::SetHeldSlot(play::SetHeldSlot { slot }));

        let menu = r.menu.as_ref().filter(|(id, _)| *id != 0);
        let mut slots: Vec<(Part, i32, i16, usize)> = Vec::new();
        // The crafting grid is the open window's, if there is one.
        for slot in if menu.is_some() { 5 } else { 0 }..46 {
            if let Some(internal) = Self::inventory_screen_slot("inventory", slot) {
                slots.push((Part::Slot(slot as i16), 0, slot as i16, internal));
            }
        }
        let mut opened = false;
        if let Some((container, name)) = menu {
            for (part, packet) in r.viewers.mirror.menu_packets(*container) {
                opened = true;
                put(part, packet);
            }
            if opened {
                let own = (0..).map_while(|slot| {
                    Self::inventory_screen_slot(name, slot).map(|internal| (slot, internal))
                });
                // The rest are the inventory's.
                slots.extend(own.filter(|(_, internal)| *internal >= 36).map(
                    |(slot, internal)| {
                        let slot = slot as i16;
                        (Part::MenuSlot(slot), *container, slot, internal)
                    },
                ));
            }
        }
        let mut stacks = HashMap::with_capacity(slots.len() + 1);
        let mut stack =
            |part: Part, now: Option<ItemStack>, packet: &dyn Fn(Option<Stack>) -> C| {
                let same = watched.stacks.get(&part) == Some(&now);
                // One window's slot may hold what the last one's did.
                let kept = watched
                    .screen
                    .get(&part)
                    .filter(|_| same && !part.of_menu());
                let written = kept.cloned().or_else(|| {
                    let item = self.to_network(&now).map(viewers::with_components);
                    takeover::encoded(&packet(item))
                });
                if let Some(written) = written {
                    out.insert(part, written);
                }
                stacks.insert(part, now);
            };
        for (part, container, slot, internal) in slots {
            stack(part, self.slot_view(internal), &|item| {
                C::ContainerSetSlot(play::ContainerSetSlot {
                    container,
                    state: 0,
                    slot,
                    item,
                })
            });
        }
        stack(Part::Carried, self.carried.clone(), &|item| {
            C::SetCursorItem(play::SetCursorItem { item })
        });
        watched.stacks = stacks;

        let dialog = self.dialog_as_shown();
        if opened || dialog.is_some() {
            // What was typed is done: it doesn't come back once this closes for the next one.
            watched.typed = None;
        }
        let typing = (self.screen == Screen::Chat)
            .then(|| self.ui.chat_screen.as_ref())
            .flatten();
        let own = if opened || dialog.is_some() {
            OwnScreen::None
        } else if let Some(chat) = typing {
            OwnScreen::Chat(chat.value())
        } else if let Some((line, _)) = &watched.typed {
            OwnScreen::Chat(line)
        } else if self.screen == Screen::Inventory {
            OwnScreen::Inventory
        } else {
            OwnScreen::None
        };
        let own = takeover::own_screen(&own);
        watched.typed = watched
            .typed
            .take()
            .and_then(|(line, left)| Some((line, left.checked_sub(1)?)));
        for (part, packet) in [
            dialog.map(|tag| {
                let dialog = play::DialogHolder::Direct(tag);
                (Part::Dialog, C::ShowDialog(play::ShowDialog { dialog }))
            }),
            Some((Part::Own, own)),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(packet) = takeover::encoded(&packet) {
                out.insert(part, packet);
            }
        }
        out
    }
}
