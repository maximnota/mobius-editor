--!nocheck
-- What sounds go through: SoundGroups and effects, as Roblox has them unless told otherwise
-- (sounds.rs does the work, from the scene).
local R = ...
local D = R.PROP_DEFAULTS
D.SoundGroup = { Volume = 0.5 }
D.SoundService = { AmbientReverb = Enum.ReverbType.NoReverb, DistanceFactor = 3.33, DopplerScale = 1, RolloffScale = 1, RespectFilteringEnabled = false, VolumetricAudio = Enum.VolumetricAudio.Automatic }
for class, own in pairs({
	EqualizerSoundEffect = { LowGain = -20, MidGain = -10, HighGain = 0 }, ReverbSoundEffect = { DecayTime = 1.5, Density = 1, Diffusion = 1, DryLevel = -6, WetLevel = 0 },
	EchoSoundEffect = { Delay = 1, DryLevel = 0, Feedback = 0.5, WetLevel = 0 }, PitchShiftSoundEffect = { Octave = 1.25 },
	CompressorSoundEffect = { Attack = 0.1, GainMakeup = 0, Ratio = 40, Release = 0.1, Threshold = -40 }, DistortionSoundEffect = { Level = 0.75 },
	TremoloSoundEffect = { Depth = 1, Duty = 0.5, Frequency = 5 }, ChorusSoundEffect = { Depth = 0.15, Mix = 0.5, Rate = 0.5 }, FlangeSoundEffect = { Depth = 0.45, Mix = 0.85, Rate = 5 },
}) do
	R.class_parents[class] = "SoundEffect"
	own.Enabled, own.Priority = true, 0
	D[class] = own
end
for class, own in pairs({
	AudioFader = { Volume = 1 }, AudioEqualizer = { LowGain = 0, MidGain = 0, HighGain = 0 }, AudioReverb = { DecayTime = 1.5, DryLevel = 0, WetLevel = 0 },
	AudioEcho = { DelayTime = 1, DryLevel = 0, Feedback = 0.5, WetLevel = 0 }, AudioPitchShifter = { Pitch = 1.25 }, AudioDistortion = { Level = 0.5 },
	AudioCompressor = { Attack = 0.1, MakeupGain = 0, Ratio = 40, Release = 0.1, Threshold = -40 }, AudioChorus = { Depth = 0.45, Mix = 0.85, Rate = 5 },
	AudioFlanger = { Depth = 0.45, Mix = 0.85, Rate = 5 }, AudioFilter = { Frequency = 2000, Gain = 0, Q = 0.707 },
}) do
	own.Bypass = false
	D[class] = own
end
