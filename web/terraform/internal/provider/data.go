package provider

import (
	"context"
	"time"

	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/datasource/schema"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

// Data sources only read. Each has one list, but for the token.

func (c *client) Configure(_ context.Context, req datasource.ConfigureRequest, _ *datasource.ConfigureResponse) {
	c.configure(req.ProviderData)
}

var (
	aText   = schema.StringAttribute{Computed: true}
	aFlag   = schema.BoolAttribute{Computed: true}
	aNumber = schema.Int32Attribute{Computed: true}
	texts   = schema.ListAttribute{Computed: true, ElementType: types.StringType}
)

func listOf(attributes map[string]schema.Attribute) schema.ListNestedAttribute {
	return schema.ListNestedAttribute{
		Computed:     true,
		NestedObject: schema.NestedAttributeObject{Attributes: attributes},
	}
}

type teamsData struct{ client }

func (*teamsData) Metadata(_ context.Context, _ datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = "triplec_teams"
}

func (*teamsData) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "All teams, by name.",
		Attributes: map[string]schema.Attribute{"teams": listOf(map[string]schema.Attribute{
			"id": aText, "name": aText, "oidc_group": aText, "manager_group": aText,
		})},
	}
}

func (d *teamsData) Read(ctx context.Context, _ datasource.ReadRequest, resp *datasource.ReadResponse) {
	all, err := d.Teams(ctx)
	if err != nil {
		resp.Diagnostics.AddError("The teams cannot be read", err.Error())
		return
	}
	type team struct {
		ID           string  `tfsdk:"id"`
		Name         string  `tfsdk:"name"`
		OIDCGroup    string  `tfsdk:"oidc_group"`
		ManagerGroup *string `tfsdk:"manager_group"`
	}
	shown := struct {
		Teams []team `tfsdk:"teams"`
	}{[]team{}}
	for _, t := range all {
		shown.Teams = append(shown.Teams, team{t.ID, t.Name, t.OIDCGroup, t.ManagerGroup})
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, shown)...)
}

type usersData struct{ client }

func (*usersData) Metadata(_ context.Context, _ datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = "triplec_users"
}

func (*usersData) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "Everybody who has signed in. Their email addresses and groups get into Terraform's state.",
		Attributes: map[string]schema.Attribute{"users": listOf(map[string]schema.Attribute{
			"id": aText, "label": aText, "email": aText, "is_admin": aFlag, "groups": texts, "blocked": aFlag,
		})},
	}
}

func (d *usersData) Read(ctx context.Context, _ datasource.ReadRequest, resp *datasource.ReadResponse) {
	all, err := d.Users(ctx)
	if err != nil {
		resp.Diagnostics.AddError("The users cannot be read", err.Error())
		return
	}
	type user struct {
		ID      string   `tfsdk:"id"`
		Label   string   `tfsdk:"label"`
		Email   *string  `tfsdk:"email"`
		IsAdmin bool     `tfsdk:"is_admin"`
		Groups  []string `tfsdk:"groups"`
		Blocked bool     `tfsdk:"blocked"`
	}
	shown := struct {
		Users []user `tfsdk:"users"`
	}{[]user{}}
	for _, u := range all {
		shown.Users = append(shown.Users, user(u))
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, shown)...)
}

type platformsData struct{ client }

func (*platformsData) Metadata(_ context.Context, _ datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = "triplec_platforms"
}

func (*platformsData) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "All platforms and the sizes that systems on them can have.",
		Attributes: map[string]schema.Attribute{"platforms": listOf(map[string]schema.Attribute{
			"id": aText, "name": aText, "kind": aText, "enabled": aFlag, "sizes": listOf(map[string]schema.Attribute{
				"id": aText, "name": aText, "cores": aNumber, "memory_mib": aNumber, "data_gib": aNumber,
			}),
		})},
	}
}

func (d *platformsData) Read(ctx context.Context, _ datasource.ReadRequest, resp *datasource.ReadResponse) {
	all, err := d.Platforms(ctx)
	if err != nil {
		resp.Diagnostics.AddError("The platforms cannot be read", err.Error())
		return
	}
	type size struct {
		ID        string `tfsdk:"id"`
		Name      string `tfsdk:"name"`
		Cores     int32  `tfsdk:"cores"`
		MemoryMiB int32  `tfsdk:"memory_mib"`
		DataGiB   int32  `tfsdk:"data_gib"`
	}
	type platform struct {
		ID      string `tfsdk:"id"`
		Name    string `tfsdk:"name"`
		Kind    string `tfsdk:"kind"`
		Enabled bool   `tfsdk:"enabled"`
		Sizes   []size `tfsdk:"sizes"`
	}
	shown := struct {
		Platforms []platform `tfsdk:"platforms"`
	}{[]platform{}}
	for _, p := range all {
		sizes := []size{}
		for _, s := range p.Sizes {
			sizes = append(sizes, size(s))
		}
		shown.Platforms = append(shown.Platforms, platform{p.ID, p.Name, p.Kind, p.Enabled, sizes})
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, shown)...)
}

type tokenData struct{ client }

func (*tokenData) Metadata(_ context.Context, _ datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = "triplec_token"
}

func (*tokenData) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "The API token that the provider uses: what it may do, and until when. Not its value.",
		Attributes: map[string]schema.Attribute{
			"name":    aText,
			"areas":   listOf(map[string]schema.Attribute{"area": aText, "change": aFlag}),
			"ends_at": aText,
			"works_until": schema.StringAttribute{
				Computed: true,
				Description: "When it ends, or when the admin who made it has to have signed in again, whichever is " +
					"sooner. Each sign-in moves that.",
			},
		},
	}
}

func (d *tokenData) Read(ctx context.Context, _ datasource.ReadRequest, resp *datasource.ReadResponse) {
	type grant struct {
		Area   string `tfsdk:"area"`
		Change bool   `tfsdk:"change"`
	}
	shown := struct {
		Name       string  `tfsdk:"name"`
		Areas      []grant `tfsdk:"areas"`
		EndsAt     string  `tfsdk:"ends_at"`
		WorksUntil string  `tfsdk:"works_until"`
	}{d.Token.Name, []grant{}, d.Token.EndsAt.Format(time.RFC3339), d.Token.WorksUntil.Format(time.RFC3339)}
	for _, g := range d.Token.Areas {
		shown.Areas = append(shown.Areas, grant(g))
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, shown)...)
}
