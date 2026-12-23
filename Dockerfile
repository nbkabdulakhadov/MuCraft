# The HTTP server, and the whole program: nothing but one static file, fonts
# and the certificates of public authorities.
#
#   docker build -t mucraft .
#   docker run --rm -p 3000:3000 mucraft
#   docker run --rm -v "$PWD:/work" mucraft convert -o letter.pdf letter.docx

FROM rust:1-alpine AS program
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked -p mucraft-cli && cp target/release/mucraft /mucraft

FROM debian:stable-slim AS files
# Liberation for Arial, Times New Roman and Courier New, Carlito for Calibri,
# Caladea for Cambria, DejaVu for signs and further alphabets, Droid for Chinese
# and Japanese, Nanum Gothic for Korean. More packages, such as the larger
# fonts-noto-cjk, are for FONTS.
ARG FONTS=""
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
        fonts-liberation fonts-crosextra-carlito fonts-crosextra-caladea fonts-dejavu-core \
        fonts-droid-fallback fonts-nanum $FONTS \
    && find /usr/share/fonts -name "Nanum*" ! -name "NanumGothic.ttf" -delete
RUN mkdir -p /out/etc/ssl/certs /out/usr/share /out/work && install -d -m 1777 /out/tmp \
    && cp /etc/ssl/certs/ca-certificates.crt /out/etc/ssl/certs/ \
    && cp -rL /usr/share/fonts /out/usr/share/ \
    && mkdir /out/licenses && for p in /usr/share/doc/fonts-*; do cp -L "$p/copyright" "/out/licenses/$(basename "$p")"; done

FROM scratch
COPY --from=files /out/ /
COPY LICENSE THIRD_PARTY.md /licenses/
COPY --from=program /mucraft /mucraft
USER 65532:65532
WORKDIR /work
EXPOSE 3000
ENTRYPOINT ["/mucraft"]
CMD ["serve"]
