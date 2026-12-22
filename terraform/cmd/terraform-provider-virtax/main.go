// Command terraform-provider-virtax is the Terraform (and OpenTofu) provider
// virtax. It has one data source, virtax_cluster_config: given the cluster
// file's settings as HCL, under the file's own names and arranged as the file
// arranges them, it renders the cluster file as TOML, which virtax-install
// reads as it reads a file a person wrote. It reaches no host and no API and
// keeps nothing.
//
//	data "virtax_cluster_config" "this" {
//	  control = [{ name = "ctl-0", ssh = "ubuntu@${var.control_ip}", at = var.control_private_ip }]
//	  # release, cluster, worker and ingress as in the cluster file
//	}
//
//	output "cluster" {
//	  value     = data.virtax_cluster_config.this.rendered
//	  sensitive = true
//	}
//
// and then:
//
//	terraform apply
//	terraform output -raw cluster > cluster.toml
//	virtax-install up cluster.toml --dry-run
//	virtax-install up cluster.toml
//
// The five arguments (release, cluster, control, worker, ingress) are dynamic
// values: Terraform drops a name that a nested attribute's object lacks
// without a word, so the provider takes each argument as it was written and
// judges every name, kind and word in it against its own table, in
// internal/provider/settings.go. cluster and worker, where keys are written,
// are sensitive as a whole, and so is rendered. The examples directory holds a
// stack whose variables stand for the hosts, and stacks that make the hosts
// and a bucket on AWS and on Google Cloud.
//
// To build it, from the terraform directory:
//
//	go build -o terraform-provider-virtax ./cmd/terraform-provider-virtax
//
// To run a stack against the provider built, name the directory it is in in a
// CLI configuration file, and give that file to Terraform:
//
//	provider_installation {
//	  dev_overrides {
//	    "registry.terraform.io/boxd-sh/virtax" = "/the/directory/it/is/in"
//	  }
//	  direct {}
//	}
//
//	TF_CLI_CONFIG_FILE=dev.tfrc terraform -chdir=examples/cluster plan
//
// OpenTofu asks its registry for every provider at init, even one under
// dev_overrides: give it a filesystem_mirror holding the binary instead.
//
// go test ./... gives the provider the settings of each of the installer's
// example cluster files, read where the installer keeps them, and compares
// what is rendered with the example, value for value; it fails on any name of
// an example the provider lacks. internal/provider/testdata/every-name.toml
// sets every name of the table, and what the provider renders from it is kept
// beside it as every-name.rendered.toml, which the installer's own tests read
// as the installer reads any cluster file. When the rendering changes, write
// that file again with VIRTAX_WRITE_RENDERED=1 go test ./internal/provider.
//
// go run ./internal/tools/reference prints the data source's reference,
// written from the same table, for the documentation.
package main

import (
	"context"
	"flag"
	"log"

	"github.com/hashicorp/terraform-plugin-framework/providerserver"

	"github.com/boxd-sh/virtax/terraform/internal/provider"
)

var version = "dev"

func main() {
	var debug bool
	flag.BoolVar(&debug, "debug", false, "run the provider with support for debuggers")
	flag.Parse()

	err := providerserver.Serve(context.Background(), provider.New(version), providerserver.ServeOpts{
		Address:         "registry.terraform.io/boxd-sh/virtax",
		Debug:           debug,
		ProtocolVersion: 6,
	})
	if err != nil {
		log.Fatal(err.Error())
	}
}
