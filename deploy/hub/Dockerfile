# The Mobius hub: accounts, published games, and a room for each game being played.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/mobius-hub /usr/local/bin/mobius-hub
# accounts and games live here: mount a Railway volume at /data, or they're lost on redeploy
ENV MOBIUS_DATA=/data
ENV PORT=8080
EXPOSE 8080
CMD ["mobius-hub"]
