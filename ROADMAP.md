# What Roblox games use that Mobius doesn't do yet

Checked against the code in December 2026. Within each part, what breaks the most games comes first.

## Not tried for real yet

These are built and pass their tests, but the tests only imitate the real thing:

- Phones, gamepads and touch: tried with made-up input, never on a real device.
- Paying: tried against a pretend Stripe. Try it in Stripe's test mode before taking money.
- Skinned meshes, layered clothing, and `LoadAsset` or `require` by a number: tried on made-up ones, not on any downloaded from Roblox.
- The hub with many people on it, and scripts asking a real website something (`HttpService`).
- Sound effects: worked out by numbers, not listened to.

## Importing the place file

- Bent meshes: attachments and particles on a Bone stay where they were, rather than go with it.
- Animations kept on Roblox's website are downloaded with your Roblox API key (set in Settings); without one, or if they aren't yours to download, they don't play.
- The pictures in a `VideoFrame`.

## Characters

- Shirts and pants on NPCs in the place made of R15 `MeshPart`s (players' own R15 characters wear them).
- Layered clothing goes with the body on NPCs made of meshes, but isn't puffed out to fit over other clothes, and isn't shown on the stickman, whose shape it isn't made for.
- The stickman's face moves by `FaceControls`: eyes closing and widening, smiles, frowns and an open mouth. Brows, cheeks and the tongue don't, nor do faces kept in animations, nor NPCs' own heads.
- `IKControl` moves at once, whatever its `SmoothTime`.

## Input

- VR.

## World and physics

- `StreamingEnabled` saves drawing what's far away, but the whole map (which players have from the download) stays in memory, and changes anywhere in it are sent to everyone, however far away they are.
- A loose union (not anchored) is solid to its outline, so things can't go into its holes.
- Ground filled by scripts is drawn half a voxel (2 studs) too high, and water is flat.
- Pictures and meshes a script makes (`EditableImage`, `EditableMesh`) show only on the machine that made them.

## Sound

- Footsteps and jumps make no sound unless the game adds one.
- Voice chat: it needs the player's microphone, a way to report and mute people, and age checks, so it's a decision before it's code. Scripts are told nobody has it on.

## Online and data

- Groups are lists kept in Game Settings, not Roblox's own, and servers outside the hub give nobody a rank (they can't tell who's who).
- A party is friends on the same server: there's no joining a game together, or inviting from inside one.
- A hub that's killed, not stopped, can lose the last second of saved data.
- `PolicyService` answers the same for everyone, whatever their age or country.
- Other places of a game are numbered by hand, in `project.json` (see README).

## Scripts

- A debugger in the editor (breakpoints, stepping, watching values), and a profiler.
- `require` and `InsertService:LoadAsset` by a number work for those written in the scripts when the place is imported; one worked out as the game runs isn't found.
- `Actor` scripts work, but one after another, not on several threads.

## Money

- A balance (Mobius's own Robux). Cards cost 30 cents a payment, so cheap things are dear: a balance topped up in larger steps fixes that, but holding people's money brings rules of its own: ask a lawyer first.
- Month passes don't renew by themselves.
- Private servers for money, items players make and sell, limited items, trading.
- Regional prices, rewarded video adverts, payouts by time played, and tax (Stripe Tax).

## Builds

- iOS and Android. Touch controls are there, but there's nothing to put on a phone yet.

## The platform

- A page for each game, with its picture, description, likes, favourites and search. The hub lists names.
- Players getting games from the hub. They need an exported build now.
- Passwords changed or recovered: accounts have no e-mail address, so a forgotten password is lost.
- Age checks, parental controls, text filtering, and a page for admins (`--admin` works from the command line).
- Looking over uploads: scripts and text are checked when published, pictures and sounds aren't.
- Team Create: several people editing at once; versions to go back to.
- Plugins, a toolbox of shared models, packages that update everywhere.
