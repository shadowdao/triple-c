package provider

import (
	"context"
	"fmt"
	"strings"

	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"terraform-provider-triplec/internal/service"
)

type teamResource struct{ client }

type teamModel struct {
	ID           types.String `tfsdk:"id"`
	Name         types.String `tfsdk:"name"`
	OIDCGroup    types.String `tfsdk:"oidc_group"`
	ManagerGroup types.String `tfsdk:"manager_group"`
	Version      types.String `tfsdk:"version"`
}

func (m teamModel) team() service.Team {
	return service.Team{
		Name:         m.Name.ValueString(),
		OIDCGroup:    m.OIDCGroup.ValueString(),
		ManagerGroup: m.ManagerGroup.ValueStringPointer(),
	}
}

func (r *teamResource) Metadata(_ context.Context, _ resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = "triplec_team"
}

func (r *teamResource) Configure(_ context.Context, req resource.ConfigureRequest, _ *resource.ConfigureResponse) {
	r.configure(req.ProviderData)
}

func (r *teamResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "A team: a name for a group of the sign-in provider, whose members can use the team's secrets and " +
			"backends. It cannot be deleted while it has any.",
		Attributes: map[string]schema.Attribute{
			"id":      idAttribute(),
			"version": versionAttribute(),
			"name":    schema.StringAttribute{Required: true, Validators: []validator.String{text(100)}},
			"oidc_group": schema.StringAttribute{
				Required:    true,
				Validators:  []validator.String{text(256)},
				Description: "The group exactly as the sign-in provider sends it: with Entra its object ID.",
			},
			"manager_group": schema.StringAttribute{
				Optional:    true,
				Validators:  []validator.String{text(256)},
				Description: "The group whose members manage the team's secrets and backends. Without it only admins do.",
			},
		},
	}
}

func (r *teamResource) ModifyPlan(ctx context.Context, req resource.ModifyPlanRequest, resp *resource.ModifyPlanResponse) {
	r.mayChange(service.Teams, req, &resp.Diagnostics)
	if resp.Diagnostics.HasError() || r.Client == nil || !req.Plan.Raw.IsNull() {
		return
	}
	var state teamModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if !resp.Diagnostics.HasError() {
		r.beforeDelete(ctx, state, &resp.Diagnostics)
	}
}

// beforeDelete says while a plan is made what will keep the team. An apply deletes the team's backends first, and
// with them their keys, and only then finds out.
func (r *teamResource) beforeDelete(ctx context.Context, team teamModel, diags *diag.Diagnostics) {
	name, id := team.Name.ValueString(), team.ID.ValueString()
	var doubts []string
	for _, area := range []string{service.Secrets, service.Backends} {
		if !r.Token.MayRead(area) {
			doubts = append(doubts, fmt.Sprintf("The API token was not given the area %q, so it is not known whether the team "+
				"has any.", area))
		}
	}
	if r.Token.MayRead(service.Secrets) {
		count, err := r.SecretsOfTeam(ctx, id)
		if err != nil {
			diags.AddError("The team's secrets cannot be looked for", err.Error())
		} else if count > 0 {
			diags.AddError("The team cannot be deleted", fmt.Sprintf("The team %q still has secrets: %d. Terraform does not "+
				"manage them. Nothing was deleted. Delete them on the page first.", name, count))
		}
	}
	if r.Token.MayRead(service.Backends) {
		backends, err := r.Backends(ctx)
		if err != nil {
			diags.AddError("The team's backends cannot be looked for", err.Error())
		}
		var names []string
		for _, backend := range backends {
			if backend.TeamID != nil && *backend.TeamID == id {
				names = append(names, backend.Name)
			}
		}
		if len(names) > 0 {
			doubts = append(doubts, "It has these backends: "+strings.Join(names, ", ")+".")
		}
	}
	if len(doubts) > 0 {
		// The name is in the title because Terraform shows only the first of several with the same one.
		diags.AddWarning(fmt.Sprintf("The team %q may have to stay", name), strings.Join(doubts, " ")+
			" The service deletes no team that has secrets or backends. If something is left that this plan does not "+
			"delete, the team stays, but its backends in this plan are gone by then.")
	}
}

func (r *teamResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan teamModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	team, err := r.CreateTeam(ctx, plan.team())
	if err != nil {
		resp.Diagnostics.AddError("The team was not made", explained(err, true))
		return
	}
	plan.ID, plan.Version = types.StringValue(team.ID), types.StringValue(team.Version)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *teamResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state teamModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	team, err := r.Team(ctx, state.ID.ValueString())
	if err != nil {
		resp.Diagnostics.AddError("The team cannot be read", err.Error())
		return
	}
	if team == nil {
		resp.State.RemoveResource(ctx)
		return
	}
	state.Name = keep(state.Name, &team.Name, service.CleanName)
	state.OIDCGroup = types.StringValue(team.OIDCGroup)
	state.ManagerGroup = types.StringPointerValue(team.ManagerGroup)
	state.Version = types.StringValue(team.Version)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *teamResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state teamModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	team := plan.team()
	team.Version = state.Version.ValueString()
	version, err := r.UpdateTeam(ctx, state.ID.ValueString(), team)
	if err != nil {
		resp.Diagnostics.AddError("The team was not changed", explained(err, false))
		return
	}
	plan.Version = types.StringValue(version)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *teamResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state teamModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	if err := r.DeleteTeam(ctx, state.ID.ValueString(), state.Version.ValueString()); err != nil {
		resp.Diagnostics.AddError("The team was not deleted", explained(err, false))
	}
}

func (r *teamResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importID(ctx, "id", req, resp)
}

// importID takes an ID as the import's.
func importID(ctx context.Context, name string, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	if err := isID(req.ID); err != nil {
		resp.Diagnostics.AddError("This is no ID to import", err.Error())
		return
	}
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root(name), strings.ToLower(req.ID))...)
}

// explained adds what to do about a name that is taken.
func explained(err error, isNew bool) string {
	if isNew && service.IsConflict(err) {
		return err.Error() + " If it is what you want to manage, import it: the data sources of this provider and the " +
			"page show what there is."
	}
	return err.Error()
}
