#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Probes what the build host's test container allows a container engine to do: namespaces (user, pid,
# mount, net), cgroup v2 and its controllers, overlayfs, seccomp, and whether an OCI runtime (runc,
# crun) is present or can run a container there, as root and rootless. Prints raw command output;
# it changes nothing outside this throwaway container. Nothing here is built.
# usage (from the repository root, in a debian:trixie container): ./ci/engine-probe.sh
set -u
export DEBIAN_FRONTEND=noninteractive
t() { echo "--- \$ $*"; timeout 30 "$@" 2>&1; echo "[exit $?]"; }
sh_t() { echo "--- \$ $1"; timeout 30 sh -c "$1" 2>&1; echo "[exit $?]"; }

echo "=== identity and kernel"
t uname -a
t id
sh_t 'grep -E "^(Cap(Inh|Prm|Eff|Bnd)|Seccomp|NoNewPrivs)" /proc/self/status'
sh_t 'cat /proc/sys/kernel/unprivileged_userns_clone /proc/sys/user/max_user_namespaces 2>&1'
sh_t 'cat /proc/self/uid_map /proc/self/gid_map'
sh_t 'cat /proc/1/cgroup; cat /proc/self/cgroup'

echo "=== cgroup"
t stat -fc %T /sys/fs/cgroup
sh_t 'cat /sys/fs/cgroup/cgroup.controllers; echo "subtree: $(cat /sys/fs/cgroup/cgroup.subtree_control)"'
sh_t 'mount | grep -E "cgroup|overlay|proc on /proc" | head -5'
sh_t 'mkdir /sys/fs/cgroup/sond-probe && echo created && cat /sys/fs/cgroup/sond-probe/cgroup.controllers && rmdir /sys/fs/cgroup/sond-probe'
sh_t 'ls /sys/fs/cgroup | head -40'

echo "=== namespaces with unshare (util-linux)"
t unshare --user --map-root-user id
t unshare --pid --fork --mount-proc sh -c 'echo pid-ns-pid=$$; ps -o pid= 2>/dev/null | head -3; ls /proc | grep -c "^[0-9]"'
t unshare --mount sh -c 'mount -t tmpfs none /mnt && echo tmpfs-mounted'
t unshare --net sh -c 'cat /proc/net/dev | wc -l'
t unshare --uts --ipc --cgroup sh -c 'hostname sond-probe && hostname'
t unshare --user --map-root-user --mount --pid --fork --mount-proc sh -c 'id; echo pid=$$'
sh_t 'mkdir -p /run/sp/l /run/sp/u /run/sp/w /run/sp/m && mount -t overlay overlay -o lowerdir=/run/sp/l,upperdir=/run/sp/u,workdir=/run/sp/w /run/sp/m && echo overlay-mounted && umount /run/sp/m'
sh_t 'unshare --user --map-root-user --mount sh -c "mkdir -p /run/sq/l /run/sq/u /run/sq/w /run/sq/m && mount -t overlay overlay -o lowerdir=/run/sq/l,upperdir=/run/sq/u,workdir=/run/sq/w /run/sq/m && echo userns-overlay-mounted"'
t ls -l /dev/fuse /dev/net/tun

echo "=== OCI runtimes present before any install"
sh_t 'command -v runc crun youki || echo none'
sh_t 'ls -l /var/run/docker.sock /run/containerd/containerd.sock 2>&1'

echo "=== runc from Debian, in this throwaway container"
apt-get update -qq >/dev/null 2>&1
t apt-get install -y -qq runc busybox-static
t runc --version
rm -rf /run/sb && mkdir -p /run/sb/rootfs/bin
cp /bin/busybox /run/sb/rootfs/bin/busybox
for a in sh echo id cat; do ln -s busybox /run/sb/rootfs/bin/$a; done
(cd /run/sb && runc spec >/dev/null 2>&1)
sed -i 's/"terminal": true/"terminal": false/; s/"sh"$/"sh", "-c", "echo hello-from-runc; id; cat \/proc\/self\/cgroup"/' /run/sb/config.json
echo "--- \$ runc run (root, default spec)"
(cd /run/sb && timeout 60 runc --root /run/runc-probe run probe-root 2>&1); echo "[exit $?]"

echo "=== rootless runc as an unprivileged user"
useradd -m probe >/dev/null 2>&1
rm -rf /run/sr && mkdir -p /run/sr/rootfs/bin
cp /bin/busybox /run/sr/rootfs/bin/busybox
for a in sh echo id cat; do ln -s busybox /run/sr/rootfs/bin/$a; done
chown -R probe:probe /run/sr
su probe -s /bin/sh -c 'cd /run/sr && runc spec --rootless' 2>&1
sed -i 's/"terminal": true/"terminal": false/; s/"sh"$/"sh", "-c", "echo hello-rootless; id"/' /run/sr/config.json
echo "--- \$ runc --rootless true run (user probe)"
su probe -s /bin/sh -c 'cd /run/sr && XDG_RUNTIME_DIR=/tmp timeout 60 runc --root /tmp/runc-rootless --rootless true run probe-rootless' 2>&1; echo "[exit $?]"
echo "=== end of probe"
exit 0
