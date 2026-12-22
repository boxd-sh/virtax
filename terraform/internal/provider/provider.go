package provider

import (
	"context"

	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/function"
	"github.com/hashicorp/terraform-plugin-framework/provider"
	"github.com/hashicorp/terraform-plugin-framework/provider/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource"
)

var _ provider.Provider = (*virtaxProvider)(nil)

type virtaxProvider struct {
	version string
}

// New makes the provider, which takes no settings of its own.
func New(version string) func() provider.Provider {
	return func() provider.Provider {
		return &virtaxProvider{version: version}
	}
}

func (p *virtaxProvider) Metadata(_ context.Context, _ provider.MetadataRequest, resp *provider.MetadataResponse) {
	resp.TypeName = "virtax"
	resp.Version = p.version
}

func (p *virtaxProvider) Schema(_ context.Context, _ provider.SchemaRequest, resp *provider.SchemaResponse) {
	resp.Schema = schema.Schema{
		MarkdownDescription: "The Virtax provider renders a Virtax cluster file from a Terraform stack. It takes no settings, reaches no host and no API, and keeps nothing.",
	}
}

func (p *virtaxProvider) Configure(_ context.Context, _ provider.ConfigureRequest, _ *provider.ConfigureResponse) {
}

func (p *virtaxProvider) DataSources(_ context.Context) []func() datasource.DataSource {
	return []func() datasource.DataSource{newClusterConfig}
}

func (p *virtaxProvider) Resources(_ context.Context) []func() resource.Resource {
	return nil
}

func (p *virtaxProvider) Functions(_ context.Context) []func() function.Function {
	return nil
}
