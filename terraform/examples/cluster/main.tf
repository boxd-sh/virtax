# A cluster file from hosts made elsewhere: the variables stand for what a
# stack that makes hosts and a bucket would hand on. Nothing here makes a
# resource, so plan and apply reach no cloud.

terraform {
  required_providers {
    virtax = {
      source = "boxd-sh/virtax"
    }
  }
}

provider "virtax" {}

variable "release" {
  description = "The Virtax release the hosts install."
  type        = string
  default     = "latest"
}

variable "control" {
  description = "The control hosts: one, three or five."
  type = list(object({
    name = string
    ssh  = string
    at   = string
  }))
  default = [
    { name = "ctl-0", ssh = "ubuntu@192.0.2.10", at = "10.0.1.10" },
    { name = "ctl-1", ssh = "ubuntu@192.0.2.11", at = "10.0.1.11" },
    { name = "ctl-2", ssh = "ubuntu@192.0.2.12", at = "10.0.1.12" },
  ]
}

variable "workers" {
  description = "The worker hosts by name."
  type = map(object({
    ssh = string
    at  = string
  }))
  default = {
    "worker-0" = { ssh = "ubuntu@192.0.2.20", at = "10.0.1.20" }
    "worker-1" = { ssh = "ubuntu@192.0.2.21", at = "10.0.1.21" }
  }
}

variable "ingress" {
  description = "The ingress host and the public addresses it carries."
  type = object({
    ssh       = string
    at        = string
    addresses = list(string)
  })
  default = {
    ssh       = "ubuntu@192.0.2.30"
    at        = "10.0.1.30"
    addresses = ["203.0.113.10", "203.0.113.11"]
  }
}

variable "bucket" {
  description = "The bucket the workers' pool is kept in."
  type = object({
    endpoint = string
    name     = string
    region   = string
  })
  default = {
    endpoint = "https://s3.home.arpa"
    name     = "virtax-pool-0123456789"
    region   = "eu-central-1"
  }
}

data "virtax_cluster_config" "this" {
  release = { version = var.release }

  cluster = {
    name_servers = ["10.0.0.53"]
    ranges = [
      { name = "ports", use = "ports", blocks = ["${var.ingress.addresses[0]}/32"], only = [{ from = 10000, to = 65535 }] },
      { name = "hosts", use = "hosts", blocks = ["${var.ingress.addresses[1]}/32"] },
    ]
    worker = {
      outside    = "eth0"
      overcommit = 1.5
      storage = {
        pools = {
          data = {
            store    = "s3"
            endpoint = var.bucket.endpoint
            bucket   = var.bucket.name
            region   = var.bucket.region
            prefix   = "cluster/data"
            size     = "1TiB"
          }
        }
      }
    }
  }

  control = var.control
  worker  = [for name, w in var.workers : { name = name, ssh = w.ssh, at = w.at }]
  ingress = [{ name = "ingress-0", ssh = var.ingress.ssh, at = var.ingress.at, addresses = var.ingress.addresses }]
}

output "cluster" {
  value     = data.virtax_cluster_config.this.rendered
  sensitive = true
}
