# A Virtax cluster on Google Cloud: control nodes, workers with nested
# virtualization (they need /dev/kvm), one ingress node with a static external
# address, and a Cloud Storage bucket for the workers' pool, reached through its
# S3-compatible XML API with an HMAC key. The stack renders the cluster file;
# virtax-install installs it.
#
#   terraform apply
#   terraform output -raw cluster > cluster.toml
#   virtax-install up cluster.toml --dry-run
#   virtax-install up cluster.toml

terraform {
  required_version = ">= 1.6"
  required_providers {
    google = {
      source  = "hashicorp/google"
      version = ">= 6.0"
    }
    virtax = {
      source = "boxd-sh/virtax"
    }
  }
}

provider "google" {
  project = var.project
  region  = var.region
  zone    = var.zone
}

provider "virtax" {}

locals {
  ssh_keys = "${var.ssh_user}:${var.ssh_public_key}"
}

resource "google_compute_network" "cluster" {
  name                    = var.name
  auto_create_subnetworks = false
}

resource "google_compute_subnetwork" "cluster" {
  name          = var.name
  network       = google_compute_network.cluster.id
  ip_cidr_range = var.network
}

resource "google_compute_firewall" "nodes" {
  name          = "${var.name}-nodes"
  network       = google_compute_network.cluster.id
  source_ranges = [var.network]
  allow {
    protocol = "all"
  }
}

resource "google_compute_firewall" "admin" {
  name          = "${var.name}-admin"
  network       = google_compute_network.cluster.id
  source_ranges = var.admin_blocks
  allow {
    protocol = "tcp"
    ports    = ["22", "7400", "7480"]
  }
}

resource "google_compute_firewall" "public" {
  name          = "${var.name}-public"
  network       = google_compute_network.cluster.id
  source_ranges = ["0.0.0.0/0"]
  target_tags   = ["virtax-ingress"]
  allow {
    protocol = "tcp"
    ports    = ["80", "443", "${var.public_ports.from}-${var.public_ports.to}"]
  }
  allow {
    protocol = "udp"
    ports    = ["${var.public_ports.from}-${var.public_ports.to}"]
  }
}

resource "google_compute_instance" "control" {
  count        = var.control_count
  name         = "${var.name}-ctl-${count.index}"
  machine_type = var.control_type
  boot_disk {
    initialize_params {
      image = var.image
      size  = 40
    }
  }
  network_interface {
    subnetwork = google_compute_subnetwork.cluster.id
    access_config {}
  }
  metadata = { ssh-keys = local.ssh_keys }
}

resource "google_compute_instance" "worker" {
  count        = var.worker_count
  name         = "${var.name}-worker-${count.index}"
  machine_type = var.worker_type
  advanced_machine_features {
    enable_nested_virtualization = true
  }
  boot_disk {
    initialize_params {
      image = var.image
      size  = 200
      type  = "pd-ssd"
    }
  }
  network_interface {
    subnetwork = google_compute_subnetwork.cluster.id
    access_config {}
  }
  metadata = { ssh-keys = local.ssh_keys }
}

# The ingress node's public address. Google translates it to the card's own
# address, so the cluster file names the card's address and ssh the public one.
resource "google_compute_address" "ingress" {
  name = "${var.name}-ingress"
}

resource "google_compute_instance" "ingress" {
  name           = "${var.name}-ingress-0"
  machine_type   = var.ingress_type
  can_ip_forward = true
  tags           = ["virtax-ingress"]
  boot_disk {
    initialize_params {
      image = var.image
      size  = 20
    }
  }
  network_interface {
    subnetwork = google_compute_subnetwork.cluster.id
    access_config {
      nat_ip = google_compute_address.ingress.address
    }
  }
  metadata = { ssh-keys = local.ssh_keys }
}

resource "google_storage_bucket" "pool" {
  name                        = "${var.name}-pool-${var.project}"
  location                    = upper(var.region)
  uniform_bucket_level_access = true
  public_access_prevention    = "enforced"
  force_destroy               = var.destroy_pool_with_stack
}

resource "google_service_account" "pool" {
  account_id   = "${var.name}-pool"
  display_name = "Virtax pool"
}

resource "google_storage_bucket_iam_member" "pool" {
  bucket = google_storage_bucket.pool.name
  role   = "roles/storage.objectAdmin"
  member = "serviceAccount:${google_service_account.pool.email}"
}

resource "google_storage_hmac_key" "pool" {
  service_account_email = google_service_account.pool.email
}

data "virtax_cluster_config" "this" {
  release = { version = var.release }

  cluster = {
    # The VPC network's own resolver.
    name_servers = ["169.254.169.254"]
    # One public address for both: ports are given out above 10000, so they
    # never meet 22, 53, 80 or 443.
    ranges = [
      { name = "ports", use = "ports", blocks = ["${google_compute_instance.ingress.network_interface[0].network_ip}/32"], only = [var.public_ports] },
      { name = "hosts", use = "hosts", blocks = ["${google_compute_instance.ingress.network_interface[0].network_ip}/32"] },
    ]
    worker = {
      outside = var.outside
      storage = {
        pools = {
          data = {
            store    = "s3"
            endpoint = "https://storage.googleapis.com"
            bucket   = google_storage_bucket.pool.name
            region   = lower(google_storage_bucket.pool.location)
            prefix   = "cluster/data"
            size     = var.pool_size
            key = {
              id     = google_storage_hmac_key.pool.access_id
              secret = google_storage_hmac_key.pool.secret
            }
          }
        }
      }
    }
  }

  control = [for i, host in google_compute_instance.control : {
    name = "ctl-${i}"
    ssh  = "${var.ssh_user}@${host.network_interface[0].access_config[0].nat_ip}"
    at   = host.network_interface[0].network_ip
  }]

  worker = [for i, host in google_compute_instance.worker : {
    name = "worker-${i}"
    ssh  = "${var.ssh_user}@${host.network_interface[0].access_config[0].nat_ip}"
    at   = host.network_interface[0].network_ip
  }]

  ingress = [{
    name      = "ingress-0"
    ssh       = "${var.ssh_user}@${google_compute_address.ingress.address}"
    at        = google_compute_instance.ingress.network_interface[0].network_ip
    addresses = [google_compute_instance.ingress.network_interface[0].network_ip]
  }]
}
