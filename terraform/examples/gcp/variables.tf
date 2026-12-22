variable "project" {
  description = "The Google Cloud project."
  type        = string
}

variable "region" {
  description = "The region."
  type        = string
  default     = "europe-west3"
}

variable "zone" {
  description = "The zone the hosts are in."
  type        = string
  default     = "europe-west3-a"
}

variable "name" {
  description = "A name for the cluster's resources."
  type        = string
  default     = "virtax"
}

variable "network" {
  description = "The subnetwork's block. It must not overlap the machines' block, 10.64.0.0/10."
  type        = string
  default     = "10.0.1.0/24"
}

variable "admin_blocks" {
  description = "The blocks the installer and vx reach the cluster from."
  type        = list(string)
}

variable "ssh_user" {
  description = "The user the installer reaches every host as."
  type        = string
  default     = "ubuntu"
}

variable "ssh_public_key" {
  description = "The public key the installer reaches every host with."
  type        = string
}

variable "image" {
  description = "The hosts' image, as project/family or a full path: a Debian-based x86_64 Linux with a generic kernel of 6.17 or later."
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
  description = "The control nodes' machine type."
  type        = string
  default     = "e2-standard-2"
}

variable "worker_count" {
  description = "Worker nodes."
  type        = number
  default     = 2
}

variable "worker_type" {
  description = "The workers' machine type: a series that offers nested virtualization."
  type        = string
  default     = "n2-standard-16"
}

variable "ingress_type" {
  description = "The ingress node's machine type."
  type        = string
  default     = "e2-standard-2"
}

variable "outside" {
  description = "The workers' card that machines' traffic to the outside leaves by."
  type        = string
  default     = "ens4"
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
