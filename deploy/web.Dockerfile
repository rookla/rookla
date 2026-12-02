# The web client served by Caddy (deploy/install.sh writes the Caddyfile).
# Build context: the built client (`client/dist`, after `npm run build`).
# No RUN steps, so it builds for every platform without emulation.
FROM caddy:2-alpine
COPY . /srv
