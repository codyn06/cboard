# Hosted cboard: one container serves the web app, /v1, /ws and /mcp on $PORT.
# Base image pinned by digest (multi-arch index for node:24-bookworm-slim, resolved 2026-11-06).
# To update: resolve the new digest for the tag and change it here in one reviewed commit.
ARG NODE_IMAGE=node:24-bookworm-slim@sha256:01d566e8d94d8c619591d78652babfccd3c6992a3dffa9ed5ab39e11cf6c70e9

FROM ${NODE_IMAGE} AS build
WORKDIR /app
ENV PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 CI=1
COPY . .
RUN npm ci
# Workspace packages build with tsc -b (the web build imports their dist output), then the web app.
RUN npx tsc -b apps/server apps/web && npm run build:web
# Drop dev dependencies (Playwright test runner, Vite, ESLint, ...) from the runtime tree.
RUN npm prune --omit=dev

FROM ${NODE_IMAGE} AS runtime
ENV NODE_ENV=production \
    CBOARD_HOSTED=1 \
    PORT=10000 \
    CBOARD_WEB_DIST=/app/apps/web/dist/site
WORKDIR /app
COPY --from=build --chown=node:node /app/package.json /app/package-lock.json ./
COPY --from=build --chown=node:node /app/node_modules ./node_modules
COPY --from=build --chown=node:node /app/apps/server/package.json ./apps/server/package.json
COPY --from=build --chown=node:node /app/apps/server/dist ./apps/server/dist
COPY --from=build --chown=node:node /app/apps/web/dist/site ./apps/web/dist/site
COPY --from=build --chown=node:node /app/packages ./packages
USER node
EXPOSE 10000
CMD ["node", "apps/server/dist/main.js"]
