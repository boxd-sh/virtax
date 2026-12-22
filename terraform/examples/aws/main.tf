# A Virtax cluster on AWS: control nodes, workers on metal hosts (they need
# /dev/kvm), one ingress node with an Elastic IP, and an S3 bucket for the
# workers' pool. The stack renders the cluster file; virtax-install installs it.
#
#   terraform apply
#   terraform output -raw cluster > cluster.toml
#   virtax-install up cluster.toml --dry-run
#   virtax-install up cluster.toml

terraform {
  required_version = ">= 1.6"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = ">= 6.0"
    }
    virtax = {
      source = "boxd-sh/virtax"
    }
  }
}

provider "aws" {
  region = var.region
}

provider "virtax" {}

data "aws_availability_zones" "here" {
  state = "available"
}

resource "aws_vpc" "cluster" {
  cidr_block           = var.network
  enable_dns_hostnames = true
  tags                 = { Name = var.name }
}

resource "aws_internet_gateway" "cluster" {
  vpc_id = aws_vpc.cluster.id
}

resource "aws_subnet" "cluster" {
  vpc_id                  = aws_vpc.cluster.id
  cidr_block              = cidrsubnet(var.network, 8, 1)
  availability_zone       = data.aws_availability_zones.here.names[0]
  map_public_ip_on_launch = true
}

resource "aws_route_table" "cluster" {
  vpc_id = aws_vpc.cluster.id
  route {
    cidr_block = "0.0.0.0/0"
    gateway_id = aws_internet_gateway.cluster.id
  }
}

resource "aws_route_table_association" "cluster" {
  subnet_id      = aws_subnet.cluster.id
  route_table_id = aws_route_table.cluster.id
}

resource "aws_security_group" "nodes" {
  name   = "${var.name}-nodes"
  vpc_id = aws_vpc.cluster.id

  ingress {
    description = "the nodes reach each other"
    from_port   = 0
    to_port     = 0
    protocol    = "-1"
    self        = true
  }
  ingress {
    description = "the installer, over ssh"
    from_port   = 22
    to_port     = 22
    protocol    = "tcp"
    cidr_blocks = var.admin_blocks
  }
  ingress {
    description = "vx and the console on the control nodes"
    from_port   = 7400
    to_port     = 7480
    protocol    = "tcp"
    cidr_blocks = var.admin_blocks
  }
  egress {
    from_port   = 0
    to_port     = 0
    protocol    = "-1"
    cidr_blocks = ["0.0.0.0/0"]
  }
}

resource "aws_security_group" "ingress" {
  name   = "${var.name}-ingress"
  vpc_id = aws_vpc.cluster.id

  ingress {
    description = "HTTPS hosts"
    from_port   = 80
    to_port     = 80
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
  }
  ingress {
    description = "HTTPS hosts"
    from_port   = 443
    to_port     = 443
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
  }
  ingress {
    description = "public ports, TCP"
    from_port   = var.public_ports.from
    to_port     = var.public_ports.to
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
  }
  ingress {
    description = "public ports, UDP"
    from_port   = var.public_ports.from
    to_port     = var.public_ports.to
    protocol    = "udp"
    cidr_blocks = ["0.0.0.0/0"]
  }
}

resource "aws_key_pair" "installer" {
  key_name   = var.name
  public_key = var.ssh_public_key
}

resource "aws_instance" "control" {
  count                  = var.control_count
  ami                    = var.ami
  instance_type          = var.control_type
  subnet_id              = aws_subnet.cluster.id
  vpc_security_group_ids = [aws_security_group.nodes.id]
  key_name               = aws_key_pair.installer.key_name
  root_block_device {
    volume_size = 40
  }
  tags = { Name = "${var.name}-ctl-${count.index}" }
}

resource "aws_instance" "worker" {
  count                  = var.worker_count
  ami                    = var.ami
  instance_type          = var.worker_type
  subnet_id              = aws_subnet.cluster.id
  vpc_security_group_ids = [aws_security_group.nodes.id]
  key_name               = aws_key_pair.installer.key_name
  iam_instance_profile   = aws_iam_instance_profile.worker.name
  root_block_device {
    volume_size = 200
  }
  tags = { Name = "${var.name}-worker-${count.index}" }
}

resource "aws_instance" "ingress" {
  ami                    = var.ami
  instance_type          = var.ingress_type
  subnet_id              = aws_subnet.cluster.id
  vpc_security_group_ids = [aws_security_group.nodes.id, aws_security_group.ingress.id]
  key_name               = aws_key_pair.installer.key_name
  source_dest_check      = false
  root_block_device {
    volume_size = 20
  }
  tags = { Name = "${var.name}-ingress-0" }
}

# The ingress node's public address. AWS translates it to the card's own
# address, so the cluster file names the card's address and ssh the public one.
resource "aws_eip" "ingress" {
  instance = aws_instance.ingress.id
  domain   = "vpc"
}

resource "aws_s3_bucket" "pool" {
  bucket_prefix = "${var.name}-pool-"
  force_destroy = var.destroy_pool_with_stack
}

resource "aws_s3_bucket_public_access_block" "pool" {
  bucket                  = aws_s3_bucket.pool.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
}

# The workers read and write the pool with their instance role, so the
# cluster file holds no key.
data "aws_iam_policy_document" "assume" {
  statement {
    actions = ["sts:AssumeRole"]
    principals {
      type        = "Service"
      identifiers = ["ec2.amazonaws.com"]
    }
  }
}

data "aws_iam_policy_document" "pool" {
  statement {
    actions   = ["s3:ListBucket"]
    resources = [aws_s3_bucket.pool.arn]
  }
  statement {
    actions   = ["s3:GetObject", "s3:PutObject", "s3:DeleteObject"]
    resources = ["${aws_s3_bucket.pool.arn}/*"]
  }
}

resource "aws_iam_role" "worker" {
  name_prefix        = "${var.name}-worker-"
  assume_role_policy = data.aws_iam_policy_document.assume.json
}

resource "aws_iam_role_policy" "pool" {
  role   = aws_iam_role.worker.id
  policy = data.aws_iam_policy_document.pool.json
}

resource "aws_iam_instance_profile" "worker" {
  name_prefix = "${var.name}-worker-"
  role        = aws_iam_role.worker.name
}

data "virtax_cluster_config" "this" {
  release = { version = var.release }

  cluster = {
    # The VPC's own resolver, at the base of its block plus two.
    name_servers = [cidrhost(var.network, 2)]
    # One public address for both: ports are given out above 10000, so they
    # never meet 22, 53, 80 or 443.
    ranges = [
      { name = "ports", use = "ports", blocks = ["${aws_instance.ingress.private_ip}/32"], only = [var.public_ports] },
      { name = "hosts", use = "hosts", blocks = ["${aws_instance.ingress.private_ip}/32"] },
    ]
    worker = {
      outside = var.outside
      storage = {
        pools = {
          data = {
            store    = "s3"
            endpoint = "https://s3.${var.region}.amazonaws.com"
            bucket   = aws_s3_bucket.pool.bucket
            region   = var.region
            prefix   = "cluster/data"
            size     = var.pool_size
          }
        }
      }
    }
  }

  control = [for i, host in aws_instance.control : {
    name = "ctl-${i}"
    ssh  = "ubuntu@${host.public_ip}"
    at   = host.private_ip
  }]

  worker = [for i, host in aws_instance.worker : {
    name = "worker-${i}"
    ssh  = "ubuntu@${host.public_ip}"
    at   = host.private_ip
  }]

  ingress = [{
    name      = "ingress-0"
    ssh       = "ubuntu@${aws_eip.ingress.public_ip}"
    at        = aws_instance.ingress.private_ip
    addresses = [aws_instance.ingress.private_ip]
  }]
}
