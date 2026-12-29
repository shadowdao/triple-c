package provider

import (
	"context"
	"strings"

	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"terraform-provider-triplec/internal/service"
)

// changedOutside is what the state has as the key's version once somebody else has changed the backend.
// Nobody can see whether the key is still the same then, so it is planned to be sent again.
const changedOutside = "unknown, since the backend was changed outside of Terraform"

type backendResource struct{ client }

type backendModel struct {
	ID         types.String `tfsdk:"id"`
	Scope      types.String `tfsdk:"scope"`
	TeamID     types.String `tfsdk:"team_id"`
	Kind       types.String `tfsdk:"kind"`
	Name       types.String `tfsdk:"name"`
	Address    types.String `tfsdk:"address"`
	Model      types.String `tfsdk:"model"`
	SmallModel types.String `tfsdk:"small_model"`
	Region     types.String `tfsdk:"region"`
	RoleARN    types.String `tfsdk:"role_arn"`
	MacAddress types.String `tfsdk:"mac_address"`
	// Only ever in the configuration.
	Key        types.String `tfsdk:"key"`
	KeyVersion types.String `tfsdk:"key_version"`
	HasKey     types.Bool   `tfsdk:"has_key"`
	Version    types.String `tfsdk:"version"`
}

func (m backendModel) backend() service.Backend {
	return service.Backend{
		Scope:      m.Scope.ValueString(),
		TeamID:     m.TeamID.ValueStringPointer(),
		Kind:       m.Kind.ValueString(),
		Name:       m.Name.ValueString(),
		Address:    m.Address.ValueStringPointer(),
		Model:      m.Model.ValueString(),
		SmallModel: m.SmallModel.ValueStringPointer(),
		Region:     m.Region.ValueStringPointer(),
		RoleARN:    m.RoleARN.ValueStringPointer(),
		MacAddress: m.MacAddress.ValueStringPointer(),
	}
}

func (r *backendResource) Metadata(_ context.Context, _ resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = "triplec_backend"
}

func (r *backendResource) Configure(_ context.Context, req resource.ConfigureRequest, _ *resource.ConfigureResponse) {
	r.configure(req.ProviderData)
}

func (r *backendResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	fixed := []planmodifier.String{stringplanmodifier.RequiresReplace()}
	resp.Schema = schema.Schema{
		Description: "Where Claude Code gets its answers from, if not from Claude, for a team or for everybody. The server " +
			"sees all prompts and code of those who use it.",
		Attributes: map[string]schema.Attribute{
			"id":      idAttribute(),
			"version": versionAttribute(),
			"scope": schema.StringAttribute{
				Required: true, PlanModifiers: fixed, Validators: []validator.String{oneOf("team", "global")},
				Description: "Who can use it: team, or global for everybody.",
			},
			"team_id": schema.StringAttribute{
				Optional: true, PlanModifiers: fixed, Validators: []validator.String{checked(isID)},
				Description: "The team, if the scope is team.",
			},
			"kind": schema.StringAttribute{
				Required:   true,
				Validators: []validator.String{oneOf(service.OllamaCloud, "ollama", "compatible", service.Bedrock)},
				Description: "ollama_cloud, ollama, compatible for LiteLLM and others that speak the Anthropic API, or bedrock " +
					"for Amazon Bedrock.",
			},
			"name": schema.StringAttribute{Required: true, Validators: []validator.String{text(100)}},
			"address": schema.StringAttribute{
				Optional: true, Validators: []validator.String{checked(service.CheckAddress)},
				Description: "Where the server is, as systems reach it. Not for ollama_cloud and bedrock, needed for the others.",
			},
			"model": schema.StringAttribute{
				Required: true, Validators: []validator.String{text(200)},
				Description: "As the server calls it. For bedrock an inference profile, such as us.anthropic. and so on, or its ARN.",
			},
			"small_model": schema.StringAttribute{
				Optional: true, Validators: []validator.String{text(200)},
				Description: "The model for side tasks. Without it, model is used for them too.",
			},
			"region": schema.StringAttribute{
				Optional: true, Validators: []validator.String{text(30)},
				Description: "The region of AWS, such as eu-central-1. Needed for bedrock, and only for it.",
			},
			"role_arn": schema.StringAttribute{
				Optional: true, Validators: []validator.String{text(200)},
				Description: "Only for bedrock: the role that gives access. The key takes it on, or the service with its own role " +
					"in AWS if there is no key.",
			},
			"mac_address": schema.StringAttribute{
				Optional: true, Validators: []validator.String{checked(service.CheckMac)},
				Description: "The hardware address of its computer, such as 00:00:5e:00:53:01, if that sleeps when nobody needs it " +
					"and is to be woken. Only for ollama and compatible.",
			},
			"key": schema.StringAttribute{
				Optional: true, WriteOnly: true, Sensitive: true,
				Description: "For bedrock ACCESS_KEY_ID:SECRET_ACCESS_KEY of an IAM user. Is in no state and no plan. It is sent only when key_version changes. Needs Terraform 1.11 or " +
					"OpenTofu 1.11.",
			},
			"key_version": schema.StringAttribute{
				Optional: true,
				Description: "Any text, such as 1 or a date. Change it to send the key, and always when kind or address " +
					"change, or the region between AWS and AWS GovCloud: a key is only for the server it was entered for. Without key and key_version Terraform leaves a " +
					"key alone that was entered on the page, and removes one that it has set itself.",
			},
			"has_key": schema.BoolAttribute{Computed: true},
		},
	}
}

func (r *backendResource) ValidateConfig(ctx context.Context, req resource.ValidateConfigRequest, resp *resource.ValidateConfigResponse) {
	var m backendModel
	resp.Diagnostics.Append(req.Config.Get(ctx, &m)...)
	if resp.Diagnostics.HasError() {
		return
	}
	refuse := func(name, why string) {
		resp.Diagnostics.AddAttributeError(path.Root(name), "These values do not go together", why)
	}
	if !m.Scope.IsUnknown() && !m.TeamID.IsUnknown() && (m.Scope.ValueString() == "team") == m.TeamID.IsNull() {
		refuse("team_id", "A backend with the scope team needs a team_id, and one with the scope global has none.")
	}
	isBedrock := m.Kind.ValueString() == service.Bedrock
	if !m.Kind.IsUnknown() && !m.Address.IsUnknown() && service.HasAddress(m.Kind.ValueString()) == m.Address.IsNull() {
		why := "ollama_cloud is always at the same address, and the other kinds need one."
		if isBedrock {
			why = "The address of bedrock follows from its region."
		}
		refuse("address", why)
	}
	if !m.Kind.IsUnknown() && !m.Region.IsUnknown() && isBedrock == m.Region.IsNull() {
		refuse("region", "bedrock needs a region, and the other kinds have none.")
	}
	if !m.Kind.IsUnknown() && !isBedrock && !m.RoleARN.IsUnknown() && !m.RoleARN.IsNull() {
		refuse("role_arn", "Only bedrock has a role.")
	}
	if !m.Kind.IsUnknown() && !service.HasAddress(m.Kind.ValueString()) && !m.MacAddress.IsUnknown() && !m.MacAddress.IsNull() {
		refuse("mac_address", "Only ollama and compatible run on a computer that can be woken.")
	}
	if !m.Key.IsUnknown() && !m.KeyVersion.IsUnknown() && m.Key.IsNull() != m.KeyVersion.IsNull() {
		refuse("key_version", "key and key_version go together: Terraform does not see that a key is another one, so the "+
			"key is sent when key_version changes.")
	}
}

func (r *backendResource) ModifyPlan(ctx context.Context, req resource.ModifyPlanRequest, resp *resource.ModifyPlanResponse) {
	r.mayChange(service.Backends, req, &resp.Diagnostics)
	if resp.Diagnostics.HasError() || req.Plan.Raw.IsNull() {
		return
	}
	var plan, state backendModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if !req.State.Raw.IsNull() {
		resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	}
	if resp.Diagnostics.HasError() || plan.KeyVersion.IsUnknown() {
		return
	}
	hasKey := !plan.KeyVersion.IsNull() || state.HasKey.ValueBool() && state.KeyVersion.IsNull()
	if plan.HasKey.IsUnknown() {
		resp.Diagnostics.Append(resp.Plan.SetAttribute(ctx, path.Root("has_key"), hasKey)...)
	}
	if !hasKey && plan.Kind.ValueString() == service.OllamaCloud {
		resp.Diagnostics.AddAttributeError(path.Root("key"), "Ollama Cloud needs a key", "Set key and key_version.")
	}
	if !hasKey && plan.Kind.ValueString() == service.Bedrock && plan.RoleARN.IsNull() {
		resp.Diagnostics.AddAttributeError(path.Root("key"), "Amazon Bedrock needs a key or a role",
			"Set key and key_version, or role_arn, or all three.")
	}
	isReplaced := !plan.Scope.Equal(state.Scope) || !plan.TeamID.Equal(state.TeamID)
	isUnknown := plan.Kind.IsUnknown() || plan.Address.IsUnknown() || plan.Region.IsUnknown()
	if isReplaced || isUnknown || !plan.KeyVersion.Equal(state.KeyVersion) {
		return
	}
	isElsewhere := !plan.Kind.Equal(state.Kind) ||
		service.CleanAddress(plan.Address.ValueString()) != service.CleanAddress(state.Address.ValueString()) ||
		service.Partition(plan.Region.ValueString()) != service.Partition(state.Region.ValueString())
	if isElsewhere && hasKey {
		resp.Diagnostics.AddAttributeError(path.Root("key_version"), "The key must be sent again",
			"The kind, the address or the part of AWS is another one, and a key goes only to the server it was entered for. Set key to the "+
				"key for that server, and change key_version.")
	}
}

// key is what is to be done with the key, given the version of the one that was sent last.
func (m backendModel) key(before types.String, diags *diag.Diagnostics) service.Key {
	if m.KeyVersion.Equal(before) {
		return service.Key{}
	}
	if m.KeyVersion.IsNull() {
		return service.Key{IsSent: true}
	}
	if m.Key.ValueString() == "" {
		diags.AddAttributeError(path.Root("key"), "The key is missing",
			"key_version says that a key is to be sent, and there is none now. Nothing was changed.")
	}
	return service.NewKey(m.Key.ValueString())
}

func (r *backendResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan, config backendModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.Config.Get(ctx, &config)...)
	if resp.Diagnostics.HasError() {
		return
	}
	key := config.key(types.StringNull(), &resp.Diagnostics)
	plan.check(&resp.Diagnostics)
	if resp.Diagnostics.HasError() {
		return
	}
	backend, err := r.CreateBackend(ctx, plan.backend(), key)
	if err != nil {
		resp.Diagnostics.AddError("The backend was not made", explained(err, true))
		return
	}
	plan.ID, plan.Version = types.StringValue(backend.ID), types.StringValue(backend.Version)
	plan.HasKey = types.BoolValue(backend.HasKey)
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

// check looks at what was not known yet when the configuration was validated.
func (m backendModel) check(diags *diag.Diagnostics) {
	if !m.MacAddress.IsNull() {
		if err := service.CheckMac(m.MacAddress.ValueString()); err != nil {
			diags.AddAttributeError(path.Root("mac_address"), "This value will not do", err.Error())
		}
	}
	if m.Address.IsNull() {
		return
	}
	if err := service.CheckAddress(m.Address.ValueString()); err != nil {
		diags.AddAttributeError(path.Root("address"), "This value will not do", err.Error())
	}
}

func (r *backendResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state backendModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	now, err := r.Backend(ctx, state.ID.ValueString())
	if err != nil {
		resp.Diagnostics.AddError("The backend cannot be read", err.Error())
		return
	}
	if now == nil {
		resp.State.RemoveResource(ctx)
		return
	}
	if !state.KeyVersion.IsNull() && state.Version.ValueString() != now.Version {
		state.KeyVersion = types.StringValue(changedOutside)
	}
	if !service.HasAddress(now.Kind) {
		// Which the service shows, and takes from nobody.
		now.Address = nil
	}
	state.Scope = types.StringValue(now.Scope)
	state.TeamID = keep(state.TeamID, now.TeamID, strings.ToLower)
	state.Kind = types.StringValue(now.Kind)
	state.Name = keep(state.Name, &now.Name, service.CleanName)
	state.Address = keep(state.Address, now.Address, service.CleanAddress)
	state.Model = types.StringValue(now.Model)
	state.SmallModel = types.StringPointerValue(now.SmallModel)
	state.Region = types.StringPointerValue(now.Region)
	state.RoleARN = types.StringPointerValue(now.RoleARN)
	state.MacAddress = keep(state.MacAddress, now.MacAddress, service.CleanMac)
	state.HasKey = types.BoolValue(now.HasKey)
	state.Version = types.StringValue(now.Version)
	resp.Diagnostics.Append(resp.State.Set(ctx, state)...)
}

func (r *backendResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state, config backendModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	resp.Diagnostics.Append(req.Config.Get(ctx, &config)...)
	if resp.Diagnostics.HasError() {
		return
	}
	key := config.key(state.KeyVersion, &resp.Diagnostics)
	plan.check(&resp.Diagnostics)
	if resp.Diagnostics.HasError() {
		return
	}
	backend := plan.backend()
	backend.Version = state.Version.ValueString()
	backend.WithMac = !state.MacAddress.IsNull()
	version, err := r.UpdateBackend(ctx, state.ID.ValueString(), backend, key)
	if err != nil {
		resp.Diagnostics.AddError("The backend was not changed", explained(err, false))
		return
	}
	plan.Version = types.StringValue(version)
	if plan.HasKey.IsUnknown() {
		plan.HasKey = types.BoolValue(state.HasKey.ValueBool() && !key.IsSent || key.IsSet())
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, plan)...)
}

func (r *backendResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state backendModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	if err := r.DeleteBackend(ctx, state.ID.ValueString(), state.Version.ValueString()); err != nil {
		resp.Diagnostics.AddError("The backend was not deleted", explained(err, false))
	}
}

func (r *backendResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	importID(ctx, "id", req, resp)
}
