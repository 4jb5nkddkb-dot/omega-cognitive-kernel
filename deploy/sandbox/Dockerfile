# Hard-isolated Omega Sandbox Worker (multi-arch: amd64 + arm64 / Oracle Cloud)
# - Runs headless Chromium + Xvfb + optional ffmpeg recording inside an ephemeral container.
# - ZERO API keys, ZERO host mounts, non-root user (`omega`), read-only rootfs compatible.
FROM debian:bookworm-slim

ENV DEBIAN_FRONTEND=noninteractive \
    DISPLAY=:99 \
    OMEGA_SANDBOX_CDP_PORT=9222 \
    OMEGA_RECORD_VIDEO=0

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    chromium \
    xvfb \
    ffmpeg \
    fonts-dejavu-core \
    fonts-noto-cjk \
    tini \
    && rm -rf /var/lib/apt/lists/*

RUN useradd --create-home --shell /bin/bash --uid 10001 omega \
    && mkdir -p /home/omega/.cache \
    && chown -R omega:omega /home/omega

COPY worker-entrypoint.sh /usr/local/bin/worker-entrypoint.sh
RUN chmod 0755 /usr/local/bin/worker-entrypoint.sh

USER omega
# Keep WORKDIR at /tmp so Docker does not auto-create /tmp/omega-sandbox as root:root 0755
# on top of the runtime tmpfs mount before the non-root entrypoint runs.
WORKDIR /tmp

EXPOSE 9222

ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/worker-entrypoint.sh"]
