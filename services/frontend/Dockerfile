# syntax=docker/dockerfile:1
FROM node:24.19.0-bookworm-slim AS build
COPY --from=oven/bun:1.4.0 /usr/local/bin/bun /usr/local/bin/bun
WORKDIR /src
COPY . .
RUN cd services/frontend && bun install --frozen-lockfile --ignore-scripts && bun run build

FROM nginx:1.30.6-alpine
COPY services/frontend/nginx.conf /etc/nginx/nginx.conf
COPY --from=build /src/services/frontend/dist/ /usr/share/nginx/html/
# All writable nginx state goes into /tmp; no privileged master or port needed.
USER 10001:10001
EXPOSE 8080
CMD ["nginx", "-g", "daemon off;"]
