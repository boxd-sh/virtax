# Virtax Installer & Release Tooling

This repository provides two installers and a release pipeline backed by Google Cloud Storage (GCS):

1. **CLI installer** (`release/install-vx.sh`): installs `vx` into a developer's `$PATH`.
2. **Cluster installer** (`virtax-install`): a standalone binary run from a laptop to provision Ubuntu/Debian Virtax clusters over SSH using systemd units and prebuilt release bundles.

## 1. Building and publishing a release

### On the pinned Ubuntu x86_64 build host

```sh
./release/build 0.1.0
```

This writes `dist/0.1.0/` containing:
- `virtax-server-linux-x86_64.tar.gz` — `virtax-{control,console,worker,vmm,ingress}`, `virtax_host.ko`, `install-node.sh`, and systemd unit files
- `virtax-guest-x86_64.tar.gz` — guest `bzImage`, `assets/` (`virtax-init`, `libvirtax_init.so`, `virtax_guest.ko`), `firmware.fd`, and `manifest`
- `vx-linux-x86_64.tar.gz` and `virtax-install-linux-x86_64`
- `virtax-sdk-<semver>.tgz` and `virtax-sdk.meta.json` (the `@virtax/sdk` TypeScript SDK)
- `virtax-{machine,cluster-proto,control-api,client,sdk}-<semver>.crate` and `virtax-rust-sdk.meta.json` (the `virtax-sdk` Rust SDK and its protocol/client crates)
- `manifest.json` (recording the version, pinned `virtax_host.ko` kernel release, and guest library SHA256) and `SHA256SUMS`

### Optional: add macOS client binaries

On a macOS machine (or CI runner) with the same repo checkout and `dist/0.1.0/` directory:

```sh
./release/build-cli 0.1.0
```

This adds `vx-darwin-<arch>.tar.gz` and `virtax-install-darwin-<arch>` and updates `SHA256SUMS`.

### Publish to GCS

```sh
./release/publish 0.1.0
```

This uploads `dist/0.1.0/*` to `gs://virtax-releases/releases/0.1.0/`, updates `releases/latest`, `latest/virtax-install-*`, the static npm registry at `gs://virtax-releases/npm/@virtax/sdk`, and the static Cargo sparse registry at `gs://virtax-releases/cargo/`, and publishes `install-vx.sh` configured for `https://storage.googleapis.com/virtax-releases`. Pass an explicit second argument (`./release/publish 0.1.0 gs://other-bucket`) to publish elsewhere.

## 2. Installing the `vx` CLI

```sh
curl -fsSL https://storage.googleapis.com/virtax-releases/install-vx.sh | sh
```

Environment overrides:
- `VIRTAX_VERSION=0.1.0` — install a specific version instead of `latest`
- `VIRTAX_INSTALL_DIR=/usr/local/bin` — override the default `~/.local/bin`

## 2b. Installing the `@virtax/sdk` TypeScript SDK

The SDK is hosted as a static npm registry in the same GCS release bucket (no npmjs.org publish required). Point the `@virtax` scope at it in `.npmrc` (works with `bun`, `npm`, `pnpm`, and `yarn`):

```ini
@virtax:registry=https://storage.googleapis.com/virtax-releases/npm/
```

Then install normally with semver ranges or `latest`:

```sh
bun add @virtax/sdk
# or
npm install @virtax/sdk
```

## 2c. Installing the `virtax-sdk` Rust SDK

The Rust SDK is hosted as a static Cargo sparse registry in the same GCS release bucket (no crates.io publish required). Register it in `.cargo/config.toml`:

```toml
[registries.virtax]
index = "sparse+https://storage.googleapis.com/virtax-releases/cargo/"
```

Then depend on `virtax-sdk` in `Cargo.toml` (imported as `virtax`):

```toml
[dependencies]
virtax-sdk = { version = "0.1", registry = "virtax" }
```

## 3. Deploying a cluster with `virtax-install`

1. Download the standalone `virtax-install` binary for your laptop into the directory for your cluster config:

   ```sh
   curl -fsSLO https://storage.googleapis.com/virtax-releases/latest/virtax-install-darwin-arm64
   chmod +x virtax-install-darwin-arm64
   ```

2. Generate a starter `cluster.toml` and fill in your hosts and NVMe-oF storage pools (workers automatically claim and return 64 GiB pool pieces from the cluster, or you can optionally pin initial `stretches`):

   ```sh
   ./virtax-install-darwin-arm64 init
   ```

3. Validate your configuration and rendered node files without touching any servers:

   ```sh
   ./virtax-install-darwin-arm64 up cluster.toml --dry-run
   ```

4. Deploy (or re-run idempotently to apply changes / add nodes):

   ```sh
   ./virtax-install-darwin-arm64 up cluster.toml
   ```

### What `up` does

- Persists generated secrets (`kek`, `node-key`, default self-signed CA if no custom issuers are set, and the operator `api-key`) in `.virtax-state/` next to `cluster.toml` (gitignored, mode `0700`/`0600`).
- Validates any explicit worker `stretches` across all workers so no two workers allocate from overlapping byte ranges of the same NVMe namespace (when `stretches` is omitted, the cluster dynamically assigns and reclaims pool pieces).
- Runs parallel SSH preflight checks on all hosts (Ubuntu/Debian, `x86_64`, passwordless `sudo`, `systemd`, plus `/dev/kvm` and exact kernel match for `virtax_host.ko` on workers).
- Converges `virtax-control.service` and `virtax-console.service` on control nodes, skipping nodes that are already up to date.
- Opens an ephemeral `ssh -L` tunnel to the control plane leader (so private-network control APIs work over SSH without public exposure).
- Reconciles workers safely:
  1. Installs, starts, and joins new workers first (`Cluster/Join`), waiting until each reports healthy capacity.
  2. Probes existing workers and skips unchanged ones without restarting services or touching `virtax_host.ko`. When a worker needs an upgrade or config change (worker, storage, guest bundle, or kmod), drains it first (`Cluster/Drain`), waits until drained, applies changes, waits for it to come back healthy, and undrains it (`Cluster/Undrain`).
  3. Drains and removes workers deleted from `cluster.toml` (`Cluster/Drain` → `Cluster/Leave`).
- Reconciles ingress nodes (joining new ones, skipping unchanged ones, and removing deleted ones via `Cluster/Leave`).

## 4. Automated releases (GitHub Actions)

`.github/workflows/release.yml` runs on demand via `workflow_dispatch` (publishing to GCS when run on `main`):
- Builds Linux `x86_64` server, guest, and CLI artifacts on `ubuntu-24.04` (building `virtax_host.ko` once for each kernel headers package in `release/kernels`).
- Builds macOS `arm64` `vx` and `virtax-install` binaries on `macos-15`.
- Authenticates to GCP via Workload Identity Federation (`virtax-release@boxd-prod-491613.iam.gserviceaccount.com`) and publishes to `gs://virtax-releases`.

Required repository secret:
- `BOXD_SH_READ_TOKEN` — GitHub token with read access to private `boxd-sh/*` Go modules (`github.com/boxd-sh/tar2ext4`).
