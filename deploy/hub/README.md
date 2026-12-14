# Mobius hub

The backend for Mobius online: accounts, published games, and a room for each game being played
(the room runs the game's server scripts; players' computers do the drawing, sound and physics).

**Railway:** connect this repo as a service (it builds the `Dockerfile`), add a **volume** (the hub finds it
wherever it's mounted; `/data` is usual), and generate a domain. Type that domain into the editor's Online tab.

**Locally:** `cargo run --release`, then use `localhost:8080` as the hub address.
`PORT` and `MOBIUS_DATA` (default `./mobius-data`) change where it listens and keeps things.

This repo is made from the editor's source: `deploy/stage.sh --hub <this folder>` in the editor
copies in the files a server needs. Run it again after changing them, then commit and push.
