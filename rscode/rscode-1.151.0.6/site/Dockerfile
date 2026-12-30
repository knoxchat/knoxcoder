# Build from the repository root, the page reads port/assets: docker build -f site/Dockerfile .
FROM oven/bun:1.4.5 AS build
WORKDIR /repo/site
COPY site/package.json site/bun.lock ./
RUN bun install --frozen-lockfile
COPY port/assets/ /repo/port/assets/
COPY port/AppIcon.png port/AppIcon.ico /repo/port/
COPY funding.json /repo/
COPY site ./
RUN bun run build

FROM nginx:1.29-alpine-slim
COPY --from=build /repo/site/out /usr/share/nginx/html
COPY site/nginx.conf /etc/nginx/conf.d/default.conf
VOLUME ["/srv/registry"]
