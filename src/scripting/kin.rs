//! What's in what, and which tags are on what, kept in step with a scene: scripts ask all the
//! time, and a Roblox place has tens of thousands of instances.
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::scene::{Entity, EntityId, Scene};

#[derive(Default)]
pub struct Kin {
    /// Each parent's children, in scene order (which is id order).
    children: HashMap<Option<EntityId>, Vec<EntityId>>,
    parents: HashMap<EntityId, Option<EntityId>>,
    pub tagged: HashMap<String, Vec<EntityId>>,
    tags: HashMap<EntityId, Vec<String>>,
    /// How much of the scene's `edits` it has seen.
    seen: (u64, usize),
}

fn put(list: &mut Vec<EntityId>, id: EntityId) {
    if let Err(at) = list.binary_search(&id) {
        list.insert(at, id);
    }
}

fn take(list: Option<&mut Vec<EntityId>>, id: EntityId) {
    if let Some(list) = list && let Ok(at) = list.binary_search(&id) {
        list.remove(at);
    }
}

impl Kin {
    /// Brings it up to date.
    pub fn follow(&mut self, scene: &Scene) {
        match scene.edits.since(self.seen) {
            Some(edited) => edited.iter().for_each(|&id| self.look(id, scene.get(id))),
            None => {
                *self = Kin::default();
                scene.entities.iter().for_each(|e| self.look(e.id, Some(e)));
            }
        }
        self.seen = scene.edits.mark();
    }

    fn look(&mut self, id: EntityId, e: Option<&Entity>) {
        let (was, now) = (self.parents.get(&id).copied(), e.map(|e| e.parent));
        if was != now {
            if let Some(old) = was {
                take(self.children.get_mut(&old), id);
            }
            if let Some(new) = now {
                put(self.children.entry(new).or_default(), id);
                self.parents.insert(id, new);
            } else {
                self.parents.remove(&id);
            }
        }
        let tags = e.and_then(|e| e.roblox.as_ref()).map_or(&[][..], |r| &r.tags);
        if self.tags.get(&id).map_or(&[][..], |t| t) != tags {
            for old in self.tags.remove(&id).unwrap_or_default() {
                take(self.tagged.get_mut(&old), id);
            }
            for new in tags {
                put(self.tagged.entry(new.clone()).or_default(), id);
            }
            self.tags.insert(id, tags.to_vec());
        }
    }

    pub fn children(&self, parent: Option<EntityId>) -> &[EntityId] {
        self.children.get(&parent).map_or(&[], |c| c)
    }
}

/// The entities of some kind, kept in step with a scene rather than looked for every frame.
#[derive(Default)]
pub struct Kind {
    seen: (u64, usize),
    ids: BTreeSet<EntityId>,
}

impl Kind {
    /// They, as last followed.
    pub fn ids(&self) -> &BTreeSet<EntityId> {
        &self.ids
    }

    pub fn follow(&mut self, scene: &Scene, fits: impl Fn(&Entity) -> bool) -> &BTreeSet<EntityId> {
        match scene.edits.since(self.seen) {
            Some(edited) => {
                for &id in edited.iter().collect::<HashSet<_>>() {
                    if scene.get(id).is_some_and(&fits) {
                        self.ids.insert(id);
                    } else {
                        self.ids.remove(&id);
                    }
                }
            }
            None => self.ids = scene.entities.iter().filter(|e| fits(e)).map(|e| e.id).collect(),
        }
        self.seen = scene.edits.mark();
        &self.ids
    }
}
