# SPDX-License-Identifier: GPL-3.0-or-later
# Pinned toolchain for scripts/cross_build_macos_exact.sh (docs/macos-build.md): Fedora 45
# by digest, clang/lld/llvm 23.1.8, cmake 4.3.0, ninja 1.13.2, the osxcross source at a pinned commit (NOT
# built: building it needs the Apple SDK, which never enters this image), and rust 1.95.0
# with the aarch64/x86_64-apple-darwin targets. Build and use with podman:
#   podman build -t narwhal-mac-cross -f scripts/macos-cross.Containerfile scripts
#   podman run --rm -v "$WORK:/work:Z" narwhal-mac-cross \
#     /src/scripts/cross_build_macos_exact.sh toolchain /work/MacOSX15.5.sdk.tar.xz /work/osxcross
#   podman run --rm --network=none -v "$PWD:/src:Z" -v "$WORK:/work:Z" \
#     -v "$CARGO_HOME/registry:/cargo/registry:Z" -e CARGO_HOME=/cargo \
#     -e NARWHAL_OSXCROSS=/work/osxcross/target narwhal-mac-cross \
#     /src/scripts/cross_build_macos_exact.sh build arm64 /work/rhino3dm-8.35.0.tar.gz /work/out 8
# (cargo runs --offline: mount a registry that already holds the locked crates.)
FROM registry.fedoraproject.org/fedora@sha256:836290ceb325c2ae577b5c0a7535c42c15bbcbb4b9719d49100ce48cfebb3109
RUN dnf -y install --setopt=install_weak_deps=False \
      clang-23.1.8-2.fc45 llvm-23.1.8-2.fc45 lld-23.1.8-2.fc45 cmake-4.3.0-7.fc45 ninja-build-1.13.2-6.fc45 \
      git-core gcc gcc-c++ make tar gzip xz bzip2 cpio patch findutils diffutils which \
      libxml2-devel openssl-devel zlib-ng-compat-devel \
    && dnf clean all
ARG OSXCROSS_COMMIT=76d9dc15fec98fb87ec3dab9701251a8a37f3bd7
RUN git clone https://github.com/tpoechtrager/osxcross /opt/osxcross-src \
    && git -C /opt/osxcross-src checkout --quiet "$OSXCROSS_COMMIT" \
    && test "$(git -C /opt/osxcross-src rev-parse HEAD)" = "$OSXCROSS_COMMIT" \
    && rm -rf /opt/osxcross-src/.git
ENV RUSTUP_HOME=/opt/rustup PATH=/opt/cargo/bin:/usr/bin:/bin
RUN curl -sSf https://sh.rustup.rs -o /tmp/rustup-init.sh \
    && CARGO_HOME=/opt/cargo sh /tmp/rustup-init.sh -y --profile minimal --default-toolchain 1.95.0 \
         --target aarch64-apple-darwin --target x86_64-apple-darwin \
    && rm /tmp/rustup-init.sh
