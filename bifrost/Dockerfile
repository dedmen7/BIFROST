FROM alpine:3.23 AS binary
ARG BUILD_VERSION=0.1.1
WORKDIR /build
COPY package/ ./
RUN set -eu; \
    file="bifrost-$(apk --print-arch)"; \
    if [ ! -f "$file" ]; then \
        wget -O "$file" "https://github.com/dedmen7/BIFROST/releases/download/v${BUILD_VERSION}/$file"; \
    fi; \
    grep "  ${file}$" SHA256SUMS > selected.sha256; \
    sha256sum -c selected.sha256; \
    mv "$file" bifrost; chmod 755 bifrost

FROM alpine:3.23
COPY --from=binary /build/bifrost /usr/local/bin/bifrost
ENTRYPOINT ["/usr/local/bin/bifrost"]
CMD ["--home-assistant"]
