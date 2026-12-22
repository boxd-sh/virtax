output "cluster" {
  description = "The cluster file: terraform output -raw cluster > cluster.toml"
  value       = data.virtax_cluster_config.this.rendered
  sensitive   = true
}

output "ingress_address" {
  description = "The public address machines are reached at: point DNS for hosts here."
  value       = google_compute_address.ingress.address
}
