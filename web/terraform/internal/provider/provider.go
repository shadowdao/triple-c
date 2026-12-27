// Package provider is what Terraform sees: the resources and data sources.
package provider

import (
	"context"
	"fmt"
	"os"
	"time"

	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/provider"
	"github.com/hashicorp/terraform-plugin-framework/provider/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"terraform-provider-triplec/internal/service"
)

const (
	tokenVariable = "TRIPLEC_TOKEN"
	// Less than that is worth a warning.
	soon = 14 * 24 * time.Hour
)

type triplec struct{ version string }

// New is for the plugin server, which asks for one each time it is configured.
func New(version string) func() provider.Provider {
	return func() provider.Provider { return &triplec{version} }
}

func (p *triplec) Metadata(_ context.Context, _ provider.MetadataRequest, resp *provider.MetadataResponse) {
	resp.TypeName, resp.Version = "triplec", p.version
}

func (*triplec) Schema(_ context.Context, _ provider.SchemaRequest, resp *provider.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "Manages teams, limits and shared backends of a Triple-C web service.",
		Attributes: map[string]schema.Attribute{
			"url": schema.StringAttribute{
				Required:    true,
				Description: "The service, such as https://triple-c.example.com. http:// is only for localhost.",
				Validators:  []validator.String{checked(service.CheckURL)},
			},
			"token": schema.StringAttribute{
				Optional:  true,
				Sensitive: true,
				Description: "An API token of the service. Better in the environment, as " + tokenVariable +
					": what is written here gets into plan files, unless it is an ephemeral variable.",
			},
			"ca_file": schema.StringAttribute{
				Optional: true,
				Description: "A file with the certificates in PEM form that alone are trusted for the service, instead of " +
					"those of the system.",
			},
		},
	}
}

func (p *triplec) Configure(ctx context.Context, req provider.ConfigureRequest, resp *provider.ConfigureResponse) {
	var config struct {
		URL    types.String `tfsdk:"url"`
		Token  types.String `tfsdk:"token"`
		CAFile types.String `tfsdk:"ca_file"`
	}
	resp.Diagnostics.Append(req.Config.Get(ctx, &config)...)
	if resp.Diagnostics.HasError() {
		return
	}
	for name, value := range map[string]types.String{"url": config.URL, "token": config.Token, "ca_file": config.CAFile} {
		if value.IsUnknown() {
			resp.Diagnostics.AddAttributeError(path.Root(name), "Not known yet",
				"It must be known when the plan is made, so it cannot come from something that is only made with it.")
		}
	}
	if resp.Diagnostics.HasError() {
		return
	}
	token := config.Token.ValueString()
	if config.Token.IsNull() {
		token = os.Getenv(tokenVariable)
	}
	if token == "" {
		resp.Diagnostics.AddAttributeError(path.Root("token"), "No API token",
			"Set "+tokenVariable+" in the environment, or token. An admin makes one on the page, in Admin > API tokens.")
		return
	}
	client, err := service.New(ctx, config.URL.ValueString(), token, config.CAFile.ValueString())
	if err != nil {
		resp.Diagnostics.AddError("The service cannot be used", err.Error())
		return
	}
	if left := time.Until(client.Token.WorksUntil); left < soon {
		resp.Diagnostics.AddWarning("The API token works only until "+client.Token.WorksUntil.Format(time.DateOnly),
			fmt.Sprintf("These are %d more days. The token %q ends on %s. If that is later, the admin who made it "+
				"only has to sign in to the service again. If not, make another one in time.",
				int(left/(24*time.Hour)), client.Token.Name, client.Token.EndsAt.Format(time.DateOnly)))
	}
	resp.ResourceData, resp.DataSourceData = client, client
}

func (*triplec) Resources(context.Context) []func() resource.Resource {
	return []func() resource.Resource{
		func() resource.Resource { return &teamResource{} },
		func() resource.Resource { return &backendResource{} },
		func() resource.Resource { return &backendRuleResource{} },
		func() resource.Resource { return &limitsResource{kind: ofDefault} },
		func() resource.Resource { return &limitsResource{kind: ofGroup} },
		func() resource.Resource { return &limitsResource{kind: ofUser} },
	}
}

func (*triplec) DataSources(context.Context) []func() datasource.DataSource {
	return []func() datasource.DataSource{
		func() datasource.DataSource { return &teamsData{} },
		func() datasource.DataSource { return &usersData{} },
		func() datasource.DataSource { return &platformsData{} },
		func() datasource.DataSource { return &tokenData{} },
	}
}

// client is what all resources and data sources have. It is nil while a configuration is only validated.
type client struct{ *service.Client }

func (c *client) configure(data any) {
	c.Client, _ = data.(*service.Client)
}

// mayChange names an area that the token was not given while a plan is made, before anything is changed. What
// may not be read is refused by the service, before that.
func (c *client) mayChange(area string, req resource.ModifyPlanRequest, diags *diag.Diagnostics) {
	if c.Client == nil || req.Plan.Raw.Equal(req.State.Raw) || c.Token.MayChange(area) {
		return
	}
	diags.AddError("The API token may not change "+area,
		fmt.Sprintf("The token %q was not given the area %q to change. Nothing was changed. Make one that has it, in "+
			"Admin > API tokens.", c.Token.Name, area))
}
