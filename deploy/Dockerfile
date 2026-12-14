# A Mobius game server: no window, plays one project and lets players join over WebSocket.
# Built from the folder deploy/stage.sh makes (the editor and engine sources, and the game in game/).
FROM rust:1-bookworm AS build
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake clang libasound2-dev \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY mobius-game-engine mobius-game-engine
COPY mobius-editor mobius-editor
WORKDIR /src/mobius-editor
# SDL2's bundled CMake build declares an old minimum version that CMake 4 refuses
ENV CMAKE_POLICY_VERSION_MINIMUM=3.5
# just the server: no editor, Python or sound
RUN cargo build --release --locked --no-default-features --features server

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends libasound2 ca-certificates \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/mobius-editor/target/release/mobius-editor /usr/local/bin/mobius-editor
COPY game /game
# Railway (and similar hosts) set PORT; 8080 otherwise
ENV PORT=8080
EXPOSE 8080
CMD ["mobius-editor", "--server", "/game"]
