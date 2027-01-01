FROM ghcr.io/anomalyco/opencode@sha256:eec89022e4457f0d8039f279ac30a12724c705a78f5d24ed57cbca2db0d7739c

RUN apk add --no-cache git curl ripgrep ca-certificates bash

# Keep persistent machines ready for smolvm machine exec.
ENTRYPOINT ["/bin/sleep", "infinity"]
