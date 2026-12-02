#!/usr/bin/env bash
set -euo pipefail

role=""
base_url=""
version=""

usage() {
    echo "usage: install-node.sh --role <control|worker|ingress> --base-url <url> --version <version>" >&2
    exit 2
}

while [ $# -gt 0 ]; do
    case "$1" in
    --role)
        role=${2:-}
        shift 2
        ;;
    --base-url)
        base_url=${2:-}
        shift 2
        ;;
    --version)
        version=${2:-}
        shift 2
        ;;
    *)
        usage
        ;;
    esac
done

case "$role" in
control | worker | ingress) ;;
*) usage ;;
esac

[ -n "$base_url" ] || usage
[ -n "$version" ] || usage

if [ "$(id -u)" -ne 0 ]; then
    echo "install-node.sh must run as root" >&2
    exit 1
fi

base_url=${base_url%/}
release_url="$base_url/releases/$version"

say() {
    printf 'virtax-node[%s]: %s\n' "$role" "$*"
}

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

ensure_packages() {
    local packages=(ca-certificates curl)
    case "$role" in
    worker) packages+=(kmod nftables e2fsprogs) ;;
    ingress) packages+=(nftables) ;;
    esac

    local missing=()
    local pkg
    for pkg in "${packages[@]}"; do
        if ! dpkg -s "$pkg" >/dev/null 2>&1; then
            missing+=("$pkg")
        fi
    done
    if [ "${#missing[@]}" -gt 0 ]; then
        say "installing packages: ${missing[*]}"
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -qq
        apt-get install -y -qq --no-install-recommends "${missing[@]}" >/dev/null
    fi
}

fetch_sums() {
    curl -fsSL --retry 3 -o "$scratch/SHA256SUMS" "$release_url/SHA256SUMS"
}

fetch_verified() {
    local name=$1 dest=$2 expected
    expected=$(awk -v file="$name" '$2 == file || $2 == ("*" file) { print $1; exit }' "$scratch/SHA256SUMS")
    if [ -z "$expected" ]; then
        echo "SHA256SUMS has no entry for $name" >&2
        exit 1
    fi
    say "downloading $name"
    curl -fsSL --retry 3 -o "$dest" "$release_url/$name"
    echo "$expected  $dest" | sha256sum --check --quiet
}

install_binary() {
    local src=$1 name=$2
    install -m 0755 "$src" "/usr/local/bin/$name.new"
    mv -f "/usr/local/bin/$name.new" "/usr/local/bin/$name"
}

install_unit() {
    local src=$1 name=$2
    install -m 0644 "$src" "/etc/systemd/system/$name"
}

install_server_bundle() {
    local stamp="/var/lib/virtax/installed-server-version-$role"
    if [ -f "$stamp" ] && [ "$(cat "$stamp")" = "$version" ]; then
        case "$role" in
        control)
            if [ -x /usr/local/bin/virtax-control ] && [ -x /usr/local/bin/virtax-console ]; then
                say "control binaries $version are already installed"
                return 0
            fi
            ;;
        worker)
            if [ -x /usr/local/bin/virtax-worker ] && [ -x /usr/local/bin/virtax-vmm ] &&
                [ -f "/lib/modules/$(uname -r)/extra/virtax_host.ko" ]; then
                say "worker binaries $version are already installed"
                return 0
            fi
            ;;
        ingress)
            if [ -x /usr/local/bin/virtax-ingress ]; then
                say "ingress binary $version is already installed"
                return 0
            fi
            ;;
        esac
    fi

    local unpack=$scratch/server
    mkdir -p "$unpack"
    fetch_verified "virtax-server-linux-x86_64.tar.gz" "$scratch/server.tar.gz"
    tar -xzf "$scratch/server.tar.gz" -C "$unpack"

    case "$role" in
    control)
        install_binary "$unpack/bin/virtax-control" virtax-control
        install_binary "$unpack/bin/virtax-console" virtax-console
        install_unit "$unpack/systemd/virtax-control.service" virtax-control.service
        install_unit "$unpack/systemd/virtax-console.service" virtax-console.service
        ;;
    worker)
        install_binary "$unpack/bin/virtax-worker" virtax-worker
        install_binary "$unpack/bin/virtax-vmm" virtax-vmm
        install_unit "$unpack/systemd/virtax-storage.service" virtax-storage.service
        install_unit "$unpack/systemd/virtax-worker.service" virtax-worker.service
        local module
        module=$(host_module_for "$unpack" "$(uname -r)") || exit 1
        install_host_module "$module"
        ;;
    ingress)
        install_binary "$unpack/bin/virtax-ingress" virtax-ingress
        install_unit "$unpack/systemd/virtax-ingress.service" virtax-ingress.service
        ;;
    esac

    printf '%s\n' "$version" >"$stamp"
}

kernel_new_enough() {
    local running=$1
    if [ "$(printf '%s\n' 6.17 "${running%%-*}" | sort -V | head -n 1)" != 6.17 ]; then
        echo "this host runs kernel $running, and the host module needs 6.17 or later" >&2
        return 1
    fi
}

release_kernels() {
    local manifest=$1 listed
    listed=$(sed -n 's/.*"kernel_releases": *\[\(.*\)\].*/\1/p' "$manifest")
    if [ -z "$listed" ]; then
        listed=$(sed -n 's/.*"kernel_release": *\("[^"]*"\).*/\1/p' "$manifest")
    fi
    printf '%s\n' "$listed" | tr ',' '\n' | tr -d ' "' | sed '/^$/d'
}

kernel_listed() {
    local manifest=$1 running=$2
    if release_kernels "$manifest" | grep -qxF "$running"; then
        return 0
    fi
    local kernels
    kernels=$(release_kernels "$manifest" | sort -V | sed ':a;N;$!ba;s/\n/, /g')
    echo "this host runs kernel $running, and release $version has the host module only for kernels ${kernels:-none}" >&2
    return 1
}

check_worker_kernel() {
    local running
    running=$(uname -r)
    fetch_sums
    fetch_verified "manifest.json" "$scratch/manifest.json"
    kernel_listed "$scratch/manifest.json" "$running" || exit 1
}

host_module_for() {
    local unpack=$1 running=$2
    if [ -f "$unpack/modules/$running/virtax_host.ko" ]; then
        printf '%s\n' "$unpack/modules/$running/virtax_host.ko"
        return 0
    fi
    if [ -d "$unpack/modules" ]; then
        local kernels
        kernels=$(find "$unpack/modules" -mindepth 2 -maxdepth 2 -name virtax_host.ko -printf '%h\n' | xargs -rn1 basename | sort -V | sed ':a;N;$!ba;s/\n/, /g')
        echo "this host runs kernel $running, and release $version has the host module only for kernels ${kernels:-none}" >&2
        return 1
    fi
    # A release from before modules/ carries one module at its top, for the kernel its vermagic names.
    printf '%s\n' "$unpack/virtax_host.ko"
}

install_host_module() {
    local module=$1
    local running expected dest
    running=$(uname -r)
    expected=$(/sbin/modinfo -F vermagic "$module" | awk '{print $1}')
    if [ "$running" != "$expected" ]; then
        echo "virtax_host.ko was built for kernel $expected, but this host runs $running" >&2
        exit 1
    fi

    dest="/lib/modules/$running/extra/virtax_host.ko"
    mkdir -p "$(dirname "$dest")"

    local changed=1
    if [ -f "$dest" ] && cmp -s "$module" "$dest"; then
        changed=0
    fi

    if [ "$changed" -eq 1 ]; then
        if grep -q '^virtax_host ' /proc/modules; then
            say "stopping worker services to replace virtax_host.ko"
            systemctl stop virtax-worker.service virtax-storage.service 2>/dev/null || true
            /sbin/rmmod virtax_host
        fi
        install -m 0644 "$module" "$dest"
        /sbin/depmod -a "$running"
    fi

    printf 'virtax_host\n' >/etc/modules-load.d/virtax.conf
    if ! grep -q '^virtax_host ' /proc/modules; then
        /sbin/modprobe virtax_host
    fi
}

install_guest_bundle() {
    local stamp=/var/lib/virtax/installed-guest-version
    if [ -f "$stamp" ] && [ "$(cat "$stamp")" = "$version" ] && [ -f /usr/share/virtax/guest/manifest ]; then
        say "guest bundle $version is already installed"
        return 0
    fi

    local staging=/usr/share/virtax/guest.new
    rm -rf "$staging"
    mkdir -p "$staging"
    fetch_verified "virtax-guest-x86_64.tar.gz" "$scratch/guest.tar.gz"
    tar -xzf "$scratch/guest.tar.gz" -C "$staging"

    if [ ! -f "$staging/bzImage" ] || [ ! -f "$staging/manifest" ]; then
        echo "guest bundle is missing bzImage or manifest" >&2
        exit 1
    fi

    rm -rf /usr/share/virtax/guest.old
    if [ -d /usr/share/virtax/guest ]; then
        mv /usr/share/virtax/guest /usr/share/virtax/guest.old
    fi
    mv "$staging" /usr/share/virtax/guest
    rm -rf /usr/share/virtax/guest.old
    printf '%s\n' "$version" >"$stamp"
}

ensure_bpffs() {
    if ! mountpoint -q /sys/fs/bpf; then
        mount -t bpf bpf /sys/fs/bpf
    fi
}

is_module_param_enabled() {
    [ "${1:-}" = "Y" ] || [ "${1:-}" = "1" ]
}

ensure_amd_avic() {
    local param="/sys/module/kvm_amd/parameters/avic"
    if ! grep -q '^kvm_amd ' /proc/modules || [ ! -r "$param" ]; then
        return 0
    fi

    local conf="/etc/modprobe.d/99-virtax-kvm-amd.conf"
    mkdir -p /etc/modprobe.d
    printf 'options kvm_amd avic=1\n' >"$conf"
    chmod 0644 "$conf"

    local current
    current=$(tr -d '[:space:]' <"$param")
    if is_module_param_enabled "$current"; then
        return 0
    fi

    if ! grep -qwE 'avic|x2avic' /proc/cpuinfo; then
        say "warning: kvm_amd has avic=$current and CPU does not advertise avic/x2avic; skipping reload"
        return 0
    fi

    if systemctl is-active --quiet virtax-worker.service 2>/dev/null; then
        say "stopping virtax-worker to reload kvm_amd with avic=1"
        systemctl stop virtax-worker.service
    fi

    if ! /sbin/rmmod kvm_amd; then
        say "warning: could not unload kvm_amd (likely in use); $conf is configured for next boot"
        return 0
    fi

    /sbin/modprobe kvm_amd

    current=$(tr -d '[:space:]' <"$param" 2>/dev/null || echo "unknown")
    if is_module_param_enabled "$current"; then
        say "enabled AMD AVIC on kvm_amd (persisted in $conf)"
    else
        say "warning: reloaded kvm_amd with $conf, but kernel kept avic=$current"
    fi
}

ensure_intel_apicv() {
    local apicv_param="/sys/module/kvm_intel/parameters/enable_apicv"
    local ipiv_param="/sys/module/kvm_intel/parameters/enable_ipiv"
    if ! grep -q '^kvm_intel ' /proc/modules || [ ! -r "$apicv_param" ]; then
        return 0
    fi

    local has_ipiv_param=0
    if [ -r "$ipiv_param" ]; then
        has_ipiv_param=1
    fi

    local conf="/etc/modprobe.d/99-virtax-kvm-intel.conf"
    mkdir -p /etc/modprobe.d
    if [ "$has_ipiv_param" -eq 1 ]; then
        printf 'options kvm_intel enable_apicv=1 enable_ipiv=1\n' >"$conf"
    else
        printf 'options kvm_intel enable_apicv=1\n' >"$conf"
    fi
    chmod 0644 "$conf"

    local apicv_current ipiv_current=""
    apicv_current=$(tr -d '[:space:]' <"$apicv_param")
    if [ "$has_ipiv_param" -eq 1 ]; then
        ipiv_current=$(tr -d '[:space:]' <"$ipiv_param")
    fi

    local cpu_has_apicv=0 cpu_has_ipiv=0
    if grep -qwE 'posted_intr|vid|vapic_reg|apicv' /proc/cpuinfo; then
        cpu_has_apicv=1
    fi
    if grep -qw 'ipi_virt' /proc/cpuinfo; then
        cpu_has_ipiv=1
    fi

    local need_reload=0
    if ! is_module_param_enabled "$apicv_current"; then
        if [ "$cpu_has_apicv" -eq 1 ]; then
            need_reload=1
        else
            say "warning: kvm_intel has enable_apicv=$apicv_current and CPU does not advertise posted_intr/vid/vapic_reg/apicv; skipping reload"
        fi
    fi

    if [ "$has_ipiv_param" -eq 1 ]; then
        if ! is_module_param_enabled "$ipiv_current"; then
            if [ "$cpu_has_ipiv" -eq 1 ] && { is_module_param_enabled "$apicv_current" || [ "$cpu_has_apicv" -eq 1 ]; }; then
                need_reload=1
            elif [ "$cpu_has_ipiv" -eq 0 ]; then
                say "warning: kvm_intel has enable_ipiv=$ipiv_current and CPU does not advertise ipi_virt; skipping IPIv reload"
            fi
        fi
    elif [ "$cpu_has_ipiv" -eq 1 ]; then
        say "warning: CPU advertises ipi_virt, but this kernel's kvm_intel has no enable_ipiv parameter"
    fi

    if [ "$need_reload" -eq 0 ]; then
        if is_module_param_enabled "$apicv_current"; then
            if [ "$has_ipiv_param" -eq 1 ] && is_module_param_enabled "$ipiv_current"; then
                say "Intel APICv/IPIv active on kvm_intel (enable_apicv=$apicv_current, enable_ipiv=$ipiv_current; persisted in $conf)"
            else
                say "Intel APICv active on kvm_intel (enable_apicv=$apicv_current; persisted in $conf)"
            fi
        fi
        return 0
    fi

    if systemctl is-active --quiet virtax-worker.service 2>/dev/null; then
        say "stopping virtax-worker to reload kvm_intel with APICv/IPIv enabled"
        systemctl stop virtax-worker.service
    fi

    if ! /sbin/rmmod kvm_intel; then
        say "warning: could not unload kvm_intel (likely in use); $conf is configured for next boot"
        return 0
    fi

    /sbin/modprobe kvm_intel

    apicv_current=$(tr -d '[:space:]' <"$apicv_param" 2>/dev/null || echo "unknown")
    if [ "$has_ipiv_param" -eq 1 ]; then
        ipiv_current=$(tr -d '[:space:]' <"$ipiv_param" 2>/dev/null || echo "unknown")
        if is_module_param_enabled "$apicv_current" && { [ "$cpu_has_ipiv" -eq 0 ] || is_module_param_enabled "$ipiv_current"; }; then
            if is_module_param_enabled "$ipiv_current"; then
                say "enabled Intel APICv/IPIv on kvm_intel (enable_apicv=$apicv_current, enable_ipiv=$ipiv_current; persisted in $conf)"
            else
                say "enabled Intel APICv on kvm_intel (enable_apicv=$apicv_current, enable_ipiv=$ipiv_current; persisted in $conf)"
            fi
        else
            say "warning: reloaded kvm_intel with $conf, but kernel kept enable_apicv=$apicv_current enable_ipiv=$ipiv_current"
        fi
    else
        if is_module_param_enabled "$apicv_current"; then
            say "enabled Intel APICv on kvm_intel (enable_apicv=$apicv_current; persisted in $conf)"
        else
            say "warning: reloaded kvm_intel with $conf, but kernel kept enable_apicv=$apicv_current"
        fi
    fi
}

# A worker on a kernel this release has no host module for is refused before anything on it is changed.
kernel_checked=0
if [ "$role" = "worker" ]; then
    kernel_new_enough "$(uname -r)" || exit 1
    if command -v curl >/dev/null 2>&1; then
        check_worker_kernel
        kernel_checked=1
    fi
fi

mkdir -p /etc/virtax /var/lib/virtax /usr/share/virtax
chmod 0700 /etc/virtax

ensure_packages
if [ "$role" = "worker" ] && [ "$kernel_checked" -eq 0 ]; then
    check_worker_kernel
fi
fetch_sums
install_server_bundle

if [ "$role" = "worker" ]; then
    ensure_amd_avic
    ensure_intel_apicv
    ensure_bpffs
    install_guest_bundle
fi

if [ "$role" = "ingress" ]; then
    ensure_bpffs
fi

systemctl daemon-reload

case "$role" in
control)
    systemctl enable virtax-control.service virtax-console.service >/dev/null
    systemctl restart virtax-control.service
    systemctl restart virtax-console.service
    say "virtax-control and virtax-console are active"
    ;;
worker)
    systemctl enable virtax-storage.service virtax-worker.service >/dev/null
    systemctl restart virtax-storage.service
    systemctl restart virtax-worker.service
    say "virtax-storage and virtax-worker are active"
    ;;
ingress)
    systemctl enable virtax-ingress.service >/dev/null
    systemctl restart virtax-ingress.service
    say "virtax-ingress is active"
    ;;
esac
