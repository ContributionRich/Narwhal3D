# SPDX-License-Identifier: GPL-3.0-or-later
# Pinned toolchain for scripts/cross_build_windows_exact.sh (docs/windows-build.md):
# Fedora 45 by digest, MinGW-w64 GCC 16.2.1 (msvcrt), cmake, ninja, Wine 11.23, and
# rust 1.95.0 with the x86_64-pc-windows-gnu target. Build and use with podman:
#   podman build -t narwhal-win-cross -f scripts/windows-cross.Containerfile scripts
#   podman run --rm -v "$PWD:/src:Z" -v "$WORK:/work:Z" -v "$CARGO_HOME/registry:/cargo/registry:Z" \
#     -e CARGO_HOME=/cargo narwhal-win-cross /src/scripts/cross_build_windows_exact.sh /work/rhino3dm-8.35.0.tar.gz /work/out 8
# (cargo runs --offline: mount a registry that already holds the locked crates.)
FROM registry.fedoraproject.org/fedora@sha256:836290ceb325c2ae577b5c0a7535c42c15bbcbb4b9719d49100ce48cfebb3109
RUN dnf -y install --setopt=install_weak_deps=False \
      mingw64-gcc-c++-16.2.1-3.fc45 mingw64-crt-14.0.0-3.fc45 mingw64-winpthreads-static-14.0.0-3.fc45 \
      cmake-4.3.0-7.fc45 ninja-build-1.13.2-6.fc45 wine-core-11.23-1.fc45 \
      git-core gcc gcc-c++ make tar gzip patch findutils diffutils \
    && dnf clean all
ENV RUSTUP_HOME=/opt/rustup PATH=/opt/cargo/bin:/usr/bin:/bin
RUN curl -sSf https://sh.rustup.rs -o /tmp/rustup-init.sh \
    && CARGO_HOME=/opt/cargo sh /tmp/rustup-init.sh -y --profile minimal --default-toolchain 1.95.0 \
         --target x86_64-pc-windows-gnu \
    && rm /tmp/rustup-init.sh
