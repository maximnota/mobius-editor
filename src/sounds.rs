//! Sounds that a Roblox place's scripts play (Sound:Play, Looped, Volume...), played through the
//! engine. Scripts ask through `World::sounds`; what finishes comes back in `World::sounds_ended`.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

use mobius_game_engine::{Engine, DecodedSound, PlaySettings, PlayingId, SoundEffect, SoundId};

use crate::scene::{Entity, EntityId};
use crate::scripting::{Level, Log, SoundCmd, World};

#[derive(Default)]
pub struct Sounds {
    /// Content id -> the loaded sound (None: there's no file for it, or it couldn't be read).
    loaded: HashMap<String, Option<SoundId>>,
    /// Sound objects playing now.
    playing: HashMap<EntityId, Playing>,
    /// Sound files scripts played (`play_sound`) since the last stop: they aren't kept track of
    /// one by one, so stopping play stops every sound.
    played_files: bool,
    /// Sound files decoded (on other threads: a long one takes a tenth of a second, which would
    /// stall the game), by path; None: it couldn't be read.
    files: HashMap<PathBuf, Option<SoundId>>,
    /// Files being decoded now, and where they come back.
    decoding: HashSet<PathBuf>,
    decoded: Option<(Sender<(PathBuf, Result<DecodedSound, String>)>, Receiver<(PathBuf, Result<DecodedSound, String>)>)>,
    /// Every sound in the project has been sent to be decoded, since Play started.
    preloaded: bool,
    /// Plays asked for while their file was still being decoded: they start once it's ready.
    waiting: Vec<SoundCmd>,
}

/// Whether a sound can play yet.
enum Load {
    Ready(SoundId),
    Missing,
    Decoding,
}

struct Playing {
    id: PlayingId,
    volume: f32,
    /// The part it's heard from, and its full-volume and furthest distances; None: everywhere.
    from: Option<(EntityId, f32, f32)>,
    /// What the volume is set to now (after distance).
    heard: f32,
    /// An AudioPlayer: how it's heard is up to the Wires it plays through (see `Routes`).
    wired: bool,
    /// What to play again, should what it goes through change so much that it takes that.
    sound: SoundId,
    speed: f32,
    looped: bool,
}

/// How the newer audio objects are joined up: AudioPlayers play through Wires into faders and
/// the like, and come out of AudioEmitters (in the world) or an AudioDeviceOutput (everywhere).
struct Routes<'a> {
    world: &'a World,
    /// From what a wire takes sound from to what it takes it to.
    wires: HashMap<EntityId, Vec<EntityId>>,
    listeners: Vec<EntityId>,
}

fn class_of(world: &World, id: EntityId) -> &str {
    world.scene.get(id).and_then(|e| e.roblox.as_ref()).map_or("", |r| r.class.as_str())
}

impl<'a> Routes<'a> {
    fn new(world: &'a World) -> Self {
        let mut routes = Self { world, wires: HashMap::new(), listeners: Vec::new() };
        for e in &world.scene.entities {
            let Some(r) = &e.roblox else { continue };
            match r.class.as_str() {
                "Wire" => {
                    let end = |name: &str| r.props.get(name).filter(|v| v["t"] == "Ref").and_then(|v| v["v"].as_u64()).map(|v| v as EntityId);
                    //(a sidechain only tells a compressor how hard to press)
                    let plain = r.props.get("TargetName").and_then(|v| v.as_str()).is_none_or(|n| n == "Input");
                    if let (Some(from), Some(to), true) = (end("SourceInstance"), end("TargetInstance"), plain) {
                        routes.wires.entry(from).or_default().push(to);
                    }
                }
                "AudioListener" => routes.listeners.push(e.id),
                _ => {}
            }
        }
        routes
    }

    /// How loud something wired up is heard (1: as it is).
    fn gain(&self, from: EntityId) -> f32 {
        self.follow(from, true, 0)
    }

    /// The effects something wired up goes through, along the first way out of it.
    fn effects(&self, from: EntityId) -> Vec<SoundEffect> {
        let mut found = Vec::new();
        let mut at = from;
        for _ in 0..24 {
            let Some(&to) = self.wires.get(&at).and_then(|w| w.first()) else { break };
            found.extend(self.world.scene.get(to).and_then(effect));
            at = to;
        }
        found
    }

    fn follow(&self, from: EntityId, in_world: bool, deep: u32) -> f32 {
        if deep > 24 {
            return 0.0; //wired in a ring
        }
        self.wires.get(&from).into_iter().flatten().map(|&to| {
            let number = |name: &str| self.world.scene.get(to)?.roblox.as_ref()?.props.get(name)?.as_f64();
            let off = self.world.scene.get(to).and_then(|e| e.roblox.as_ref()?.props.get("Bypass")?.as_bool()).unwrap_or(false);
            match class_of(self.world, to) {
                "AudioDeviceOutput" => 1.0,
                //heard by the listener, and on from there
                "AudioEmitter" if in_world => self.emitted(to) * self.listened(deep + 1),
                "AudioEmitter" | "" => 0.0,
                "AudioFader" if !off => number("Volume").unwrap_or(1.0) as f32 * self.follow(to, in_world, deep + 1),
                _ => self.follow(to, in_world, deep + 1),
            }
        }).sum()
    }

    /// What of a sound an emitter gives off reaches the camera.
    fn emitted(&self, emitter: EntityId) -> f32 {
        let scene = &self.world.scene;
        //(one in storage, or not in a part, isn't anywhere)
        let mut up = scene.get(emitter).and_then(|e| e.parent);
        let Some(place) = up else { return 0.0 };
        while let Some(id) = up {
            if matches!(class_of(self.world, id), "ReplicatedStorage" | "ServerStorage" | "ReplicatedFirst" | "StarterPack" | "StarterGui" | "StarterPlayer") {
                return 0.0;
            }
            up = scene.get(id).and_then(|e| e.parent);
        }
        let distance = scene.world_matrix(place).w_axis.truncate().distance(self.world.camera.position);
        let list = |name: &str| -> Vec<f32> {
            scene.get(emitter).and_then(|e| e.roblox.as_ref()?.props.get(name)?.get("v")?.as_array().cloned())
                .unwrap_or_default().iter().filter_map(|v| v.as_f64()).map(|v| v as f32).collect()
        };
        let curve = list("DistanceAttenuation");
        if !curve.is_empty() {
            return along(&curve, distance);
        }
        let bounds = list("DistanceAttenuationBounds");
        rolloff(distance, bounds.first().copied().unwrap_or(4.0), bounds.get(1).copied().unwrap_or(10000.0))
    }

    /// How loud what's heard in the world comes out of the speakers: places wire an AudioListener
    /// to them. (One with none is heard by the camera.)
    fn listened(&self, deep: u32) -> f32 {
        let wired: Vec<f32> = self.listeners.iter().filter(|l| self.wires.contains_key(l)).map(|&l| self.follow(l, false, deep)).collect();
        if wired.is_empty() { 1.0 } else { wired.into_iter().fold(0.0, f32::max) }
    }
}

/// What an effect object does to a sound (None: it isn't one, or it's off).
fn effect(e: &Entity) -> Option<SoundEffect> {
    use crate::constraints::{boolean, class, enum_name, num};
    if boolean(e, "Enabled") == Some(false) || boolean(e, "Bypass") == Some(true) {
        return None;
    }
    let n = |name: &str, default: f32| num(e, name).unwrap_or(default);
    Some(match class(e) {
        "EqualizerSoundEffect" => SoundEffect::Equalizer { low: n("LowGain", -20.0), mid: n("MidGain", -10.0), high: n("HighGain", 0.0) },
        "AudioEqualizer" => SoundEffect::Equalizer { low: n("LowGain", 0.0), mid: n("MidGain", 0.0), high: n("HighGain", 0.0) },
        "ReverbSoundEffect" | "AudioReverb" => SoundEffect::Reverb { decay: n("DecayTime", 1.5), dry: n("DryLevel", -6.0), wet: n("WetLevel", 0.0) },
        "EchoSoundEffect" => SoundEffect::Echo { delay: n("Delay", 1.0), feedback: n("Feedback", 0.5), dry: n("DryLevel", 0.0), wet: n("WetLevel", 0.0) },
        "AudioEcho" => SoundEffect::Echo { delay: n("DelayTime", 1.0), feedback: n("Feedback", 0.5), dry: n("DryLevel", 0.0), wet: n("WetLevel", 0.0) },
        "PitchShiftSoundEffect" => SoundEffect::Pitch(n("Octave", 1.25)),
        "AudioPitchShifter" => SoundEffect::Pitch(n("Pitch", 1.25)),
        "CompressorSoundEffect" => {
            SoundEffect::Compressor { threshold: n("Threshold", -40.0), ratio: n("Ratio", 40.0), attack: n("Attack", 0.1), release: n("Release", 0.1), makeup: n("GainMakeup", 0.0) }
        }
        "AudioCompressor" => {
            SoundEffect::Compressor { threshold: n("Threshold", -40.0), ratio: n("Ratio", 40.0), attack: n("Attack", 0.1), release: n("Release", 0.1), makeup: n("MakeupGain", 0.0) }
        }
        "DistortionSoundEffect" | "AudioDistortion" => SoundEffect::Distortion(n("Level", 0.75)),
        "TremoloSoundEffect" => SoundEffect::Tremolo { rate: n("Frequency", 5.0), depth: n("Depth", 1.0) },
        "ChorusSoundEffect" | "AudioChorus" => SoundEffect::Waver { rate: n("Rate", 0.5), depth: n("Depth", 0.15), mix: n("Mix", 0.5), longest: 0.05 },
        "FlangeSoundEffect" | "AudioFlanger" => SoundEffect::Waver { rate: n("Rate", 5.0), depth: n("Depth", 0.45), mix: n("Mix", 0.85), longest: 0.01 },
        "AudioFilter" => SoundEffect::Filter { cutoff: n("Frequency", 2000.0), high: enum_name(e, "FilterType").is_some_and(|t| t.starts_with("Highpass")) },
        _ => return None,
    })
}

/// The echo of the place everything in the world is heard in (SoundService.AmbientReverb).
fn surroundings(world: &World) -> Option<SoundEffect> {
    let service = world.scene.entities.iter().find(|e| crate::constraints::class(e) == "SoundService")?;
    let (decay, wet) = match crate::constraints::enum_name(service, "AmbientReverb")? {
        "NoReverb" => return None,
        "PaddedCell" | "Room" | "LivingRoom" | "CarpettedHallway" => (0.5, -22.0),
        "Bathroom" | "StoneRoom" | "StoneCorridor" | "Hallway" => (1.8, -12.0),
        "Auditorium" | "ConcertHall" | "Hangar" | "Arena" | "ParkingLot" => (4.0, -13.0),
        "Cave" | "SewerPipe" | "UnderWater" | "Quarry" => (2.9, -9.0),
        "Alley" | "City" | "Forest" | "Mountains" | "Plain" => (1.5, -20.0),
        _ => (1.5, -15.0),
    };
    Some(SoundEffect::Reverb { decay, dry: 0.0, wet })
}

/// How loud a Sound's SoundGroups let it be, and what it goes through: its own effects, then its
/// group's, then what that group is in.
fn grouped(world: &World, sound: EntityId, in_world: Option<SoundEffect>) -> (f32, Vec<SoundEffect>) {
    let scene = &world.scene;
    let mut volume = 1.0;
    let mut effects = Vec::new();
    let mut at = Some(sound);
    for _ in 0..8 {
        let Some(e) = at.and_then(|id| scene.get(id)) else { break };
        let mut own: Vec<(f32, SoundEffect)> = scene.children(Some(e.id)).filter_map(|e| Some((crate::constraints::num(e, "Priority").unwrap_or(0.0), effect(e)?))).collect();
        own.sort_by(|a, b| b.0.total_cmp(&a.0));
        effects.extend(own.into_iter().map(|(_, effect)| effect));
        at = if e.id == sound {
            crate::constraints::reference(e, "SoundGroup")
        } else {
            volume *= crate::constraints::num(e, "Volume").unwrap_or(0.5).max(0.0);
            e.parent.filter(|p| class_of(world, *p) == "SoundGroup")
        };
    }
    effects.extend(in_world);
    (volume, effects)
}

/// The height at `x` of a curve through points, each an x then a height, in order.
fn along(curve: &[f32], x: f32) -> f32 {
    let mut last: Option<(f32, f32)> = None;
    for p in curve.chunks_exact(2) {
        if x <= p[0] {
            return match last {
                Some((x0, y0)) if p[0] > x0 => y0 + (p[1] - y0) * (x - x0) / (p[0] - x0),
                _ => p[1],
            };
        }
        last = Some((p[0], p[1]));
    }
    last.map_or(1.0, |l| l.1)
}

/// How loud a sound in a part is at a distance: Roblox's inverse roll-off.
fn rolloff(distance: f32, near: f32, far: f32) -> f32 {
    if distance >= far {
        0.0
    } else if distance <= near.max(0.01) {
        1.0
    } else {
        near.max(0.01) / distance
    }
}

impl Sounds {
    /// Does what scripts asked this frame, and tells them what finished.
    pub fn update(&mut self, engine: &mut Engine, world: &mut World) {
        if !self.preloaded {
            self.preloaded = true;
            self.preload(&world.project);
        }
        self.collect_decoded(engine, world);
        let mut cmds = std::mem::take(&mut self.waiting);
        cmds.extend(std::mem::take(&mut world.sounds));
        for cmd in cmds {
            match cmd {
                SoundCmd::Play { entity, content, volume, speed, looped, from, rolloff: (near, far) } => {
                    if let Some(old) = self.playing.remove(&entity) {
                        engine.stop_playing(old.id);
                    }
                    let first = !self.loaded.contains_key(&content);
                    let sound = match self.load(&world.project, &content) {
                        Load::Ready(sound) => Some(sound),
                        Load::Missing => None,
                        Load::Decoding => {
                            self.waiting.push(SoundCmd::Play { entity, content, volume, speed, looped, from, rolloff: (near, far) });
                            continue;
                        }
                    };
                    let Some(sound) = sound else {
                        if first && !content.is_empty() {
                            let text = format!("The sound {content} isn't in the project (import the place again with the Roblox API key to get it)");
                            world.logs.push(Log { level: Level::Warning, text });
                        }
                        continue;
                    };
                    //a sound in a part (or attachment) is heard from there
                    let part = world.scene.get(entity).and_then(|e| e.parent).filter(|&p| {
                        world.scene.get(p).is_some_and(|p| p.shape != crate::scene::Shape::None || p.roblox.as_ref().is_some_and(|r| r.class == "Attachment"))
                    });
                    let from_part = part.map(|p| (p, near, far));
                    let wired = class_of(world, entity) == "AudioPlayer";
                    let from_part = from_part.filter(|_| !wired);
                    let (gain, effects) = if wired {
                        let routes = Routes::new(world);
                        (routes.gain(entity), routes.effects(entity))
                    } else {
                        let (group, effects) = grouped(world, entity, from_part.and_then(|_| surroundings(world)));
                        (group * from_part.map_or(1.0, |f| Self::gain_at(world, f)), effects)
                    };
                    let heard = world.choices.volume * volume * gain;
                    if let Some(id) = engine.play_sound_through(sound, PlaySettings { volume: heard, speed, looped, from }, &effects) {
                        self.playing.insert(entity, Playing { id, volume, from: from_part, heard, wired, sound, speed, looped });
                    }
                }
                SoundCmd::PlayFile { path, volume } => {
                    let key = format!("file:{path}");
                    let sound = match self.loaded.get(&key) {
                        Some(done) => *done,
                        None => {
                            let full = world.project.join(&path);
                            let sound = engine.load_sound(&full.to_string_lossy());
                            if let Err(e) = &sound {
                                world.logs.push(Log { level: Level::Warning, text: format!("Couldn't play {path}: {e}") });
                            }
                            let sound = sound.ok();
                            self.loaded.insert(key, sound);
                            sound
                        }
                    };
                    if let Some(sound) = sound {
                        engine.play_sound_with(sound, PlaySettings { volume: volume * world.choices.volume, ..Default::default() });
                        self.played_files = true;
                    }
                }
                SoundCmd::Stop(entity) => {
                    self.waiting.retain(|w| !matches!(w, SoundCmd::Play { entity: e, .. } if *e == entity));
                    if let Some(old) = self.playing.remove(&entity) {
                        engine.stop_playing(old.id);
                    }
                }
                SoundCmd::Set { entity, volume, speed } => {
                    if let Some(p) = self.playing.get_mut(&entity) {
                        (p.volume, p.speed) = (volume, speed);
                        p.heard = -1.0; //set again below
                        engine.set_playing_speed(p.id, speed);
                    }
                }
            }
        }
        //closer or further from the camera
        let routes = self.playing.values().any(|p| p.wired).then(|| Routes::new(world));
        let surroundings = if self.playing.values().any(|p| p.from.is_some()) { surroundings(world) } else { None };
        for (&entity, p) in self.playing.iter_mut() {
            let (gain, effects) = match &routes {
                Some(routes) if p.wired => (routes.gain(entity), routes.effects(entity)),
                _ => {
                    let (group, effects) = grouped(world, entity, surroundings.filter(|_| p.from.is_some()));
                    (group * p.from.map_or(1.0, |f| Self::gain_at(world, f)), effects)
                }
            };
            let heard = p.volume * gain * world.choices.volume;
            if !engine.set_playing_effects(p.id, &effects) && engine.is_playing(p.id) {
                let from = engine.playing_position(p.id);
                engine.stop_playing(p.id);
                if let Some(id) = engine.play_sound_through(p.sound, PlaySettings { volume: heard, speed: p.speed, looped: p.looped, from }, &effects) {
                    p.id = id;
                }
            }
            if (heard - p.heard).abs() > 0.005 || heard == 0.0 && p.heard > 0.0 {
                engine.set_playing_volume(p.id, heard);
                p.heard = heard;
            }
        }
        let ended: Vec<EntityId> = self.playing.iter().filter(|(_, p)| !engine.is_playing(p.id)).map(|(e, _)| *e).collect();
        for entity in ended {
            self.playing.remove(&entity);
            world.sounds_ended.push(entity);
        }
    }

    fn gain_at(world: &World, (part, near, far): (EntityId, f32, f32)) -> f32 {
        let at = world.scene.world_matrix(part).w_axis.truncate();
        rolloff(at.distance(world.camera.position), near, far)
    }

    pub fn stop_all(&mut self, engine: &mut Engine) {
        //a sound that wasn't there may have been added before the next Play
        self.loaded.retain(|_, sound| sound.is_some());
        self.files.retain(|_, sound| sound.is_some());
        self.waiting.clear();
        self.preloaded = false;
        if !self.playing.is_empty() || self.played_files {
            engine.stop_all_sounds();
            self.playing.clear();
            self.played_files = false;
        }
    }

    fn load(&mut self, project: &Path, content: &str) -> Load {
        let ready = |sound: Option<SoundId>| sound.map_or(Load::Missing, Load::Ready);
        if let Some(done) = self.loaded.get(content) {
            return ready(*done);
        }
        let Some(path) = file_for(project, content) else {
            self.loaded.insert(content.to_string(), None);
            return Load::Missing;
        };
        if let Some(done) = self.files.get(&path) {
            self.loaded.insert(content.to_string(), *done);
            return ready(*done);
        }
        self.decode(path);
        Load::Decoding
    }

    /// Starts decoding a sound file on another thread (unless it's already on its way).
    fn decode(&mut self, path: PathBuf) {
        if self.files.contains_key(&path) || !self.decoding.insert(path.clone()) {
            return;
        }
        let send = self.decoded.get_or_insert_with(channel).0.clone();
        std::thread::spawn(move || {
            let sound = mobius_game_engine::decode_sound_file(&path);
            let _ = send.send((path, sound));
        });
    }

    /// When Play starts: decodes every sound the project has, so they're ready when wanted.
    fn preload(&mut self, project: &Path) {
        let mut stack = vec![project.join("Roblox").join("Sounds")];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for path in entries.flatten().map(|e| e.path()) {
                let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                if path.is_dir() {
                    stack.push(path);
                } else if matches!(ext.as_str(), "ogg" | "mp3" | "wav") {
                    self.decode(path);
                }
            }
        }
    }

    /// Adds the sounds that finished decoding.
    fn collect_decoded(&mut self, engine: &mut Engine, world: &mut World) {
        let Some((_, receive)) = &self.decoded else { return };
        while let Ok((path, sound)) = receive.try_recv() {
            self.decoding.remove(&path);
            let id = match sound {
                Ok(sound) => Some(engine.add_decoded_sound(sound)),
                Err(e) => {
                    eprintln!("{e}");
                    None
                }
            };
            if let (Some(id), Some(stem)) = (id, path.file_stem()) {
                world.sound_lengths.insert(stem.to_string_lossy().into_owned(), engine.sound_length(id));
            }
            self.files.insert(path, id);
        }
    }
}

/// The project's copy of a Roblox sound (imported into Roblox/Sounds), if there is one.
fn file_for(project: &Path, content: &str) -> Option<std::path::PathBuf> {
    let content = content.trim();
    if let Some(builtin) = content.strip_prefix("rbxasset://") {
        let path = project.join("Roblox/Sounds/builtin").join(builtin.replace(['/', '\\'], "_"));
        return path.exists().then_some(path);
    }
    let digits = crate::scripting::sound_number(content)?;
    ["ogg", "mp3", "wav"].iter().map(|ext| project.join(format!("Roblox/Sounds/{digits}.{ext}"))).find(|p| p.exists())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{RobloxData, Scene};

    #[test]
    fn follows_wires() {
        let mut scene = Scene::default();
        let mut add = |class: &str, parent: Option<EntityId>, props: serde_json::Value| {
            let mut e = Entity { name: class.into(), ..Default::default() };
            e.parent = parent;
            let serde_json::Value::Object(props) = props else { panic!() };
            e.roblox = Some(RobloxData { class: class.into(), props: props.into_iter().collect(), ..Default::default() });
            scene.add(e)
        };
        let none = || serde_json::json!({});
        let car = add("Part", None, none());
        let stored = add("ReplicatedStorage", None, none());
        let player = add("AudioPlayer", Some(car), none());
        let press = add("AudioCompressor", Some(car), none());
        let fader = add("AudioFader", Some(car), serde_json::json!({ "Volume": 0.5 }));
        let emitter = add("AudioEmitter", Some(car), serde_json::json!({ "DistanceAttenuation": { "t": "Curve", "v": [10.0, 1.0, 110.0, 0.0] } }));
        let listener = add("AudioListener", None, none());
        let main = add("AudioFader", None, serde_json::json!({ "Volume": 0.8 }));
        let out = add("AudioDeviceOutput", None, none());
        let spare = add("AudioEmitter", Some(stored), none());
        let (quiet, beep, ring) = (add("AudioPlayer", None, none()), add("AudioPlayer", None, none()), add("AudioPlayer", None, none()));
        for (from, to, pin) in [(player, press, "Input"), (player, fader, "Sidechain"), (press, fader, "Input"), (fader, emitter, "Input"), (listener, main, "Input"),
            (main, out, "Input"), (quiet, spare, "Input"), (beep, main, "Input"), (ring, ring, "Input")]
        {
            let end = |id: EntityId| serde_json::json!({ "t": "Ref", "v": id });
            add("Wire", None, serde_json::json!({ "SourceInstance": end(from), "TargetInstance": end(to), "TargetName": pin }));
        }
        let mut world = World::new(scene, Default::default());
        let mut gains = |x: f32| {
            world.camera.position = glam::Vec3::new(x, 0.0, 0.0);
            let routes = Routes::new(&world);
            [player, quiet, beep, ring, out].map(|id| (routes.gain(id) * 1000.0).round() / 1000.0)
        };
        assert_eq!(gains(5.0), [0.4, 0.0, 0.8, 0.0, 0.0]);
        assert_eq!(gains(60.0), [0.2, 0.0, 0.8, 0.0, 0.0]);
        assert_eq!(gains(500.0)[0], 0.0);
    }

    /// Groups in groups turn a sound down and pass on their effects, in order.
    #[test]
    fn sounds_go_through_their_groups() {
        let mut scene = Scene::default();
        let mut add = |class: &str, parent: Option<EntityId>, props: serde_json::Value| {
            let props = serde_json::from_value(props).unwrap();
            scene.add(Entity { parent, roblox: Some(RobloxData { class: class.into(), props, ..Default::default() }), ..Default::default() })
        };
        let service = add("SoundService", None, serde_json::json!({ "AmbientReverb": { "t": "Enum", "e": "ReverbType", "v": "Cave" } }));
        let all = add("SoundGroup", Some(service), serde_json::json!({ "Volume": 0.5 }));
        add("EqualizerSoundEffect", Some(all), serde_json::json!({ "LowGain": -5.0, "MidGain": 0.0 }));
        let music = add("SoundGroup", Some(all), serde_json::json!({ "Volume": 0.4 }));
        let song = add("Sound", None, serde_json::json!({ "SoundGroup": { "t": "Ref", "v": music } }));
        add("PitchShiftSoundEffect", Some(song), serde_json::json!({ "Octave": 0.5 }));
        add("TremoloSoundEffect", Some(song), serde_json::json!({ "Enabled": false }));
        let world = World::new(scene, Default::default());
        let (volume, effects) = grouped(&world, song, surroundings(&world));
        assert!((volume - 0.2).abs() < 1e-4);
        assert_eq!(effects[..2], [SoundEffect::Pitch(0.5), SoundEffect::Equalizer { low: -5.0, mid: 0.0, high: 0.0 }]);
        assert!(matches!(effects[2..], [SoundEffect::Reverb { .. }]));
    }

    #[test]
    fn finds_files() {
        let dir = std::env::temp_dir().join(format!("mobius-sounds-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Roblox/Sounds")).unwrap();
        std::fs::write(dir.join("Roblox/Sounds/42.ogg"), b"OggS").unwrap();
        assert!(file_for(&dir, "rbxassetid://42").is_some());
        assert!(file_for(&dir, "http://www.roblox.com/asset/?id=42").is_some());
        assert!(file_for(&dir, "rbxassetid://43").is_none());
        std::fs::remove_dir_all(dir).ok();
    }
}
