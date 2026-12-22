package provider

import (
	"context"

	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

var (
	_ datasource.DataSource                   = (*clusterConfig)(nil)
	_ datasource.DataSourceWithValidateConfig = (*clusterConfig)(nil)
)

type clusterConfig struct{}

func newClusterConfig() datasource.DataSource { return &clusterConfig{} }

func (d *clusterConfig) Metadata(_ context.Context, req datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_cluster_config"
}

func (d *clusterConfig) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	resp.Schema = dataSourceSchema()
}

const notACluster = "the settings do not describe a cluster"

func refusals(problems []problem) diag.Diagnostics {
	var diags diag.Diagnostics
	for _, p := range problems {
		diags.AddAttributeError(p.at, notACluster, p.why)
	}
	return diags
}

func (d *clusterConfig) ValidateConfig(_ context.Context, req datasource.ValidateConfigRequest, resp *datasource.ValidateConfigResponse) {
	_, problems := readSettings(req.Config.Raw)
	resp.Diagnostics.Append(refusals(problems)...)
}

func (d *clusterConfig) Read(ctx context.Context, req datasource.ReadRequest, resp *datasource.ReadResponse) {
	settings, problems := readSettings(req.Config.Raw)
	if len(problems) > 0 {
		resp.Diagnostics.Append(refusals(problems)...)
		return
	}
	resp.State.Raw = req.Config.Raw.Copy()
	rendered := types.StringUnknown()
	if req.Config.Raw.IsFullyKnown() && settings.fullyKnown() {
		rendered = types.StringValue(render(settings))
	}
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("rendered"), rendered)...)
}
