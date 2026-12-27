package provider

import (
	"context"
	"strings"

	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"terraform-provider-triplec/internal/service"
)

type backendRuleResource struct{ client }

type backendRuleModel struct {
	// Said in words, so that a group that comes from nowhere does not become everybody.
	Scope       types.String `tfsdk:"scope"`
	Group       types.String `tfsdk:"group"`
	UserID      types.String `tfsdk:"user_id"`
	Name        types.String `tfsdk:"name"`
	Backends    types.Set    `tfsdk:"backends"`
	OwnBackends types.Bool   `tfsdk:"own_backends"`
	OwnKeys     types.Bool   `tfsdk:"own_keys"`
	ClaudeLogin types.Bool   `tfsdk:"claude_login"`
	Version     types.String `tfsdk:"version"`
}

const (
	forEverybody = "everybody"
	forGroup     = "group"
	forUser      = "user"
)

func (m backendRuleModel) rule() service.BackendRule {
	return service.BackendRule{
		Group:       m.Group.ValueStringPointer(),
		User:        m.UserID.ValueStringPointer(),
		Name:        m.Name.ValueStringPointer(),
		Backends:    idsOf(m.Backends),
		OwnBackends: m.OwnBackends.ValueBool(),
		OwnKeys:     m.OwnKeys.ValueBool(),
		ClaudeLogin: m.ClaudeLogin.ValueBool(),
		Version:     m.Version.ValueString(),
	}
}

func (r *backendRuleResource) Metadata(_ context.Context, _ resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = "triplec_backend_rule"
}

func (r *backendRuleResource) Configure(_ context.Context, req resource.ConfigureRequest, _ *resource.ConfigureResponse) {
	r.configure(req.ProviderData)
}

func (r *backendRuleResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	fixed := []planmodifier.String{stringplanmodifier.RequiresReplace()}
	allows := func(what string) schema.Attribute { return schema.BoolAttribute{Required: true, Description: what} }
	resp.Schema = schema.Schema{
		Description: "What people may open Claude Code with. Nobody is limited to whom no rule applies. It decides what Triple-C " +
			"gives to terminals, and does not stop somebody from signing in to Claude in a shell: for that, limit the network " +
			"of the systems.",
		Attributes: map[string]schema.Attribute{
			"version": versionAttribute(),
			"scope": schema.StringAttribute{
				Required: true, PlanModifiers: fixed,
				Validators: []validator.String{oneOf(forEverybody, forGroup, forUser)},
				Description: "Whom it is for: everybody, group or user. The rules for everybody and for groups count together: one is " +
					"enough to allow a backend, and all have to allow the rest. One for a user takes the place of all others, also of " +
					"stricter ones that are made later.",
			},
			"group": schema.StringAttribute{
				Optional: true, PlanModifiers: fixed, Validators: []validator.String{text(256)},
				Description: "The group exactly as the sign-in provider sends it: with Entra its object ID.",
			},
			"user_id": schema.StringAttribute{
				Optional: true, PlanModifiers: fixed, Validators: []validator.String{checked(isID)},
				Description: "The user's ID, as in the data source triplec_users.",
			},
			"name": schema.StringAttribute{
				Optional: true, Validators: []validator.String{text(100)},
				Description: "What the page calls the group, for providers that send IDs.",
			},
			"backends": schema.SetAttribute{
				ElementType: types.StringType, Required: true, Validators: []validator.Set{ids{}},
				Description: "IDs of the backends for everybody and of teams that may be used. With [] none may.",
			},
			"own_backends": allows("Whether people may use backends that they have added themselves."),
			"own_keys": allows("Whether an Anthropic key, an AWS credential for Bedrock or a variable that leads Claude Code " +
				"elsewhere reaches their terminals, if they have saved it themselves, or a team's manager for the team."),
			"claude_login": allows("Whether Claude Code opens with Claude although no key is shared with them."),
		},
	}
}

func (r *backendRuleResource) ValidateConfig(
	ctx context.Context, req resource.ValidateConfigRequest, resp *resource.ValidateConfigResponse,
) {
	var m backendRuleModel
	resp.Diagnostics.Append(req.Config.Get(ctx, &m)...)
	if resp.Diagnostics.HasError() || m.Scope.IsUnknown() {
		return
	}
	refuse := func(name, why string) {
		resp.Diagnostics.AddAttributeError(path.Root(name), "These values do not go together", why)
	}
	scope := m.Scope.ValueString()
	if !m.Group.IsUnknown() && (scope == forGroup) == m.Group.IsNull() {
		refuse("group", "A rule with the scope group needs a group, and the others have none.")
	}
	if !m.UserID.IsUnknown() && (scope == forUser) == m.UserID.IsNull() {
		refuse("user_id", "A rule with the scope user needs a user_id, and the others have none.")
	}
	if scope != forGroup && !m.Name.IsUnknown() && !m.Name.IsNull() {
		refuse("name", "Only a rule for a group has a name.")
	}
}

func (r *backendRuleResource) ModifyPlan(
	_ context.Context, req resource.ModifyPlanRequest, resp *resource.ModifyPlanResponse,
) {
	r.mayChange(service.BackendRules, req, &resp.Diagnostics)
}

func (r *backendRuleResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan backendRuleModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	version, err := r.first(ctx, plan)
	if err != nil {
		resp.Diagnostics.AddError("The rule was not made", err.Error())
		return
	}
	plan.Version = types.StringValue(version)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

// first makes a rule where there is none, and replaces none that Terraform does not know.
func (r *backendRuleResource) first(ctx context.Context, plan backendRuleModel) (string, error) {
	rule := plan.rule()
	now, none, err := r.BackendRule(ctx, rule)
	if err != nil {
		return "", err
	}
	if now != nil {
		return "", service.ErrExists
	}
	rule.Version = none
	return r.SetBackendRule(ctx, rule)
}

func (r *backendRuleResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state backendRuleModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	now, _, err := r.BackendRule(ctx, state.rule())
	if err != nil {
		resp.Diagnostics.AddError("The rule cannot be read", err.Error())
		return
	}
	if now == nil {
		resp.State.RemoveResource(ctx)
		return
	}
	state.Name = keep(state.Name, now.Name, service.CleanName)
	if state.Backends.IsNull() || !service.SameIDs(idsOf(state.Backends), now.Backends) {
		state.Backends = setOf(now.Backends)
	}
	state.OwnBackends, state.OwnKeys = types.BoolValue(now.OwnBackends), types.BoolValue(now.OwnKeys)
	state.ClaudeLogin, state.Version = types.BoolValue(now.ClaudeLogin), types.StringValue(now.Version)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *backendRuleResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state backendRuleModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	rule := plan.rule()
	var err error
	// A backend that is replaced is gone by now, and has left the rule.
	if rule.Version, err = r.WithoutRemoved(ctx, state.rule()); err == nil {
		rule.Version, err = r.SetBackendRule(ctx, rule)
	}
	if err != nil {
		resp.Diagnostics.AddError("The rule was not changed", err.Error())
		return
	}
	plan.Version = types.StringValue(rule.Version)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *backendRuleResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state backendRuleModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	if err := r.RemoveBackendRule(ctx, state.rule()); err != nil {
		resp.Diagnostics.AddError("The rule was not removed", err.Error())
	}
}

func (r *backendRuleResource) ImportState(
	ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse,
) {
	set := func(name, value string) {
		resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root(name), value)...)
	}
	kind, value, _ := strings.Cut(req.ID, "=")
	switch {
	case req.ID == forEverybody:
		set("scope", forEverybody)
	case kind == forGroup && value != "":
		set("scope", forGroup)
		set("group", value)
	case kind == forUser && isID(value) == nil:
		set("scope", forUser)
		set("user_id", strings.ToLower(value))
	default:
		resp.Diagnostics.AddError("This is no ID to import", "It must be everybody, group= with the group, or user= with the ID of a user.")
	}
}
