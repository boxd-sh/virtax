package provider

import (
	"github.com/hashicorp/terraform-plugin-framework/datasource/schema"
)

const renderedDoc = "The cluster file as TOML, as virtax-install reads it: every setting given, under its own name, and nothing that was left out. Sensitive: a stack that hands it on as an output marks the output sensitive."

const dataSourceDoc = "Renders a Virtax cluster file (TOML) from the cluster file's own settings, written as HCL under the file's own names and arranged as the file arranges them. It reaches no host and no API: the file it gives is read by `virtax-install up` as a file a person wrote."

// The five arguments are dynamic: Terraform drops, without a word, a name that
// a nested attribute's object lacks, so the provider takes each argument as it
// was written and judges every name, kind and word in it against its own
// table.
func dataSourceSchema() schema.Schema {
	attributes := map[string]schema.Attribute{
		"rendered": schema.StringAttribute{
			Computed:            true,
			Sensitive:           true,
			MarkdownDescription: renderedDoc,
		},
	}
	for _, f := range clusterFile.fields {
		attributes[f.name] = schema.DynamicAttribute{
			Optional:            true,
			Sensitive:           f.sensitive,
			MarkdownDescription: f.doc + " " + shapeOf(f) + ", as the [reference](#reference) gives it.",
		}
	}
	return schema.Schema{MarkdownDescription: dataSourceDoc, Attributes: attributes}
}

func shapeOf(f *setting) string {
	if f.kind == kTables {
		return "A list of objects"
	}
	return "An object"
}
