variable "region" {
  description = "The AWS region."
  type        = string
  default     = "eu-central-1"
}

variable "name" {
  description = "A name for the cluster's resources."
  type        = string
  default     = "virtax"
}

variable "network" {
  description = "The VPC's block. It must not overlap the machines' block, 10.64.0.0/10."
  type        = string
  default     = "10.0.0.0/16"
}

variable "admin_blocks" {
  description = "The blocks the installer and vx reach the cluster from."
  type        = list(string)
}

variable "ssh_public_key" {
  description = "The public key the installer reaches every host with."
  type        = string
}

variable "ami" {
  description = "The hosts' AMI in the region: a Debian-based x86_64 Linux with a generic kernel of 6.17 or later."
  type        = string
}

variable "release" {
  description = "The Virtax release: \"latest\" or a version."
  type        = string
  default     = "latest"
}

variable "control_count" {
  description = "Control nodes: 1, 3 or 5."
  type        = number
  default     = 3
}

variable "control_type" {
  description = "The control nodes' instance type."
  type        = string
  default     = "m7i.large"
}

variable "worker_count" {
  description = "Worker nodes."
  type        = number
  default     = 2
}

variable "worker_type" {
  description = "The workers' instance type. Workers need /dev/kvm, so a metal type."
  type        = string
  default     = "m7i.metal-24xl"
}

variable "ingress_type" {
  description = "The ingress node's instance type."
  type        = string
  default     = "c7i.large"
}

variable "outside" {
  description = "The workers' card that machines' traffic to the outside leaves by."
  type        = string
  default     = "ens5"
}

variable "public_ports" {
  description = "The span of public ports the cluster gives out."
  type        = object({ from = number, to = number })
  default     = { from = 10000, to = 65535 }
}

variable "pool_size" {
  description = "The pool's size, such as 1TiB."
  type        = string
  default     = "1TiB"
}

variable "destroy_pool_with_stack" {
  description = "Whether destroying the stack empties and deletes the pool's bucket, machines' disks included."
  type        = bool
  default     = false
}
