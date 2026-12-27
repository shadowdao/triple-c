package provider

import (
	"context"
	"fmt"
	"math"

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

type limitsKind int

const (
	ofDefault limitsKind = iota
	ofGroup
	ofUser
)

// limitsResource is three resources that differ only in whose limits they are.
type limitsResource struct {
	client
	kind limitsKind
}

// limitsModel has what all three have. `Of` is the group or the user, and `Name` only a group's; the
// schemas of the others lack them, so each attribute is read and written by itself.
type limitsModel struct {
	Of, Name, Version                              types.String
	MaxSystems, MaxCores, MaxMemoryMiB, MaxDataGiB types.Int32
	// Unknown in a plan that changes something, if the configuration does not say it.
	MaxSnapshots types.Int32
	Sizes        types.Set
}

// owner is the attribute that says whose limits they are. The default has none.
func (r *limitsResource) owner() string {
	return map[limitsKind]string{ofGroup: "group", ofUser: "user_id"}[r.kind]
}

func (r *limitsResource) fields(m *limitsModel) map[string]any {
	fields := map[string]any{
		"max_systems": &m.MaxSystems, "max_cores": &m.MaxCores, "max_memory_mib": &m.MaxMemoryMiB,
		"max_data_gib": &m.MaxDataGiB, "max_snapshots": &m.MaxSnapshots, "sizes": &m.Sizes, "version": &m.Version,
	}
	if r.kind != ofDefault {
		fields[r.owner()] = &m.Of
	}
	if r.kind == ofGroup {
		fields["name"] = &m.Name
	}
	return fields
}

type readable interface {
	GetAttribute(context.Context, path.Path, any) diag.Diagnostics
}

type writable interface {
	SetAttribute(context.Context, path.Path, any) diag.Diagnostics
}

func (r *limitsResource) load(ctx context.Context, given readable, diags *diag.Diagnostics) limitsModel {
	var m limitsModel
	for name, field := range r.fields(&m) {
		diags.Append(given.GetAttribute(ctx, path.Root(name), field)...)
	}
	return m
}

func (r *limitsResource) store(ctx context.Context, state writable, m limitsModel, diags *diag.Diagnostics) {
	for name, field := range r.fields(&m) {
		diags.Append(state.SetAttribute(ctx, path.Root(name), field)...)
	}
}

func (m limitsModel) values() service.LimitValues {
	values := service.LimitValues{
		MaxSystems:   m.MaxSystems.ValueInt32(),
		MaxCores:     m.MaxCores.ValueInt32(),
		MaxMemoryMiB: m.MaxMemoryMiB.ValueInt32(),
		MaxDataGiB:   m.MaxDataGiB.ValueInt32(),
		Sizes:        sizesOf(m.Sizes),
		Version:      m.Version.ValueString(),
	}
	if !m.MaxSnapshots.IsUnknown() {
		values.MaxSnapshots = m.MaxSnapshots.ValueInt32Pointer()
	}
	return values
}

// find is nil if there are none.
func (r *limitsResource) find(ctx context.Context, of string) (*service.GroupLimits, error) {
	switch r.kind {
	case ofGroup:
		return r.GroupLimits(ctx, of)
	case ofUser:
		limits, err := r.UserLimits(ctx, of)
		if limits == nil {
			return nil, err
		}
		return &service.GroupLimits{LimitValues: *limits}, err
	default:
		all, err := r.Limits(ctx)
		return &service.GroupLimits{LimitValues: all.Default}, err
	}
}

// save sets the limits in `m`, which were made from this version, and notes there what only the service knows.
func (r *limitsResource) save(ctx context.Context, m *limitsModel, version string) error {
	version, err := r.set(ctx, *m, version)
	if err != nil {
		return err
	}
	m.Version = types.StringValue(version)
	if m.MaxSnapshots.IsUnknown() {
		m.MaxSnapshots = types.Int32Null()
		// The limits are saved, so an error now must not look as if they were not. The next plan has the number.
		if now, err := r.find(ctx, m.Of.ValueString()); err == nil && now != nil {
			m.MaxSnapshots = types.Int32PointerValue(now.MaxSnapshots)
		}
	}
	return nil
}

// set replaces the limits with this version by those in `m`, and answers the new version.
func (r *limitsResource) set(ctx context.Context, m limitsModel, version string) (string, error) {
	values := m.values()
	values.Version = version
	switch r.kind {
	case ofGroup:
		limits := service.GroupLimits{Name: m.Name.ValueStringPointer(), LimitValues: values}
		return r.SetGroupLimits(ctx, m.Of.ValueString(), limits)
	case ofUser:
		return r.SetUserLimits(ctx, m.Of.ValueString(), values)
	default:
		return r.SetDefaultLimits(ctx, values)
	}
}

func (r *limitsResource) Metadata(_ context.Context, _ resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = map[limitsKind]string{
		ofDefault: "triplec_default_limits", ofGroup: "triplec_group_limits", ofUser: "triplec_user_limits",
	}[r.kind]
}

func (r *limitsResource) Configure(_ context.Context, req resource.ConfigureRequest, _ *resource.ConfigureResponse) {
	r.configure(req.ProviderData)
}

func (r *limitsResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	most := func(most int32, of string) schema.Attribute {
		return schema.Int32Attribute{Required: true, Validators: []validator.Int32{from{0, most}}, Description: of}
	}
	attributes := map[string]schema.Attribute{
		"version":        versionAttribute(),
		"max_systems":    most(50, "Of all systems, also stopped ones."),
		"max_cores":      most(math.MaxInt32, "Of running systems together."),
		"max_memory_mib": most(math.MaxInt32, "Of running systems together."),
		"max_data_gib":   most(math.MaxInt32, "Of the data disks of all systems, also stopped ones."),
		"max_snapshots": schema.Int32Attribute{
			Optional: true, Computed: true, Validators: []validator.Int32{from{0, 10}},
			Description: "Of each system, for itself. Without it the number stays as it is, and what is set on the page is left alone.",
		},
		"sizes": schema.SetAttribute{
			ElementType: types.StringType,
			Optional:    true,
			Validators:  []validator.Set{ids{}},
			Description: "IDs of the sizes that can be chosen for a new system. Without it all can, and with [] none.",
		},
	}
	owner := func(check checked, of string) schema.Attribute {
		return schema.StringAttribute{
			Required: true, Validators: []validator.String{check}, Description: of,
			PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace()},
		}
	}
	description := ""
	switch r.kind {
	case ofDefault:
		description = "What each user may have who has no limits of their own or of a group. There is only one, and it " +
			"cannot be deleted: destroying it leaves the limits as they are."
	case ofGroup:
		description = "What each member of a group of the sign-in provider may have. It is not what the group shares."
		attributes["group"] = owner(text(256), "The group exactly as the sign-in provider sends it: with Entra its object ID.")
		attributes["name"] = schema.StringAttribute{
			Optional:    true,
			Description: "What the page calls the group, for providers that send IDs.",
			Validators:  []validator.String{text(100)},
		}
	case ofUser:
		description = "What one user may have, whatever their groups have. The user must have signed in once."
		attributes["user_id"] = owner(isID, "The user's ID, as in the data source triplec_users.")
	}
	resp.Schema = schema.Schema{Description: description, Attributes: attributes}
}

// ModifyPlan says what is lost with the first limits for everybody: those there are were never in a plan.
func (r *limitsResource) ModifyPlan(ctx context.Context, req resource.ModifyPlanRequest, resp *resource.ModifyPlanResponse) {
	r.mayChange(service.Limits, req, &resp.Diagnostics)
	if resp.Diagnostics.HasError() || r.Client == nil || r.kind != ofDefault {
		return
	}
	if req.Plan.Raw.IsNull() {
		resp.Diagnostics.AddWarning("The limits for everybody stay",
			"There are always limits for everybody. Terraform only stops managing them.")
		return
	}
	if !req.State.Raw.IsNull() {
		return
	}
	all, err := r.Limits(ctx)
	if err != nil {
		resp.Diagnostics.AddError("The limits cannot be read", err.Error())
		return
	}
	plan := r.load(ctx, req.Plan, &resp.Diagnostics)
	if now := all.Default; !now.Is(plan.values()) {
		sizes, snapshots := "all", ""
		if now.Sizes != nil {
			sizes = fmt.Sprint(now.Sizes)
		}
		if plan.values().MaxSnapshots != nil && now.MaxSnapshots != nil {
			snapshots = fmt.Sprintf(" max_snapshots %d,", *now.MaxSnapshots)
		}
		resp.Diagnostics.AddWarning("The present limits for everybody are replaced",
			fmt.Sprintf("They are: max_systems %d, max_cores %d, max_memory_mib %d, max_data_gib %d,%s sizes %s.",
				now.MaxSystems, now.MaxCores, now.MaxMemoryMiB, now.MaxDataGiB, snapshots, sizes))
	}
}

func (r *limitsResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	plan := r.load(ctx, req.Plan, &resp.Diagnostics)
	if resp.Diagnostics.HasError() {
		return
	}
	if err := r.first(ctx, &plan); err != nil {
		resp.Diagnostics.AddError("The limits were not set", err.Error())
		return
	}
	r.store(ctx, &resp.State, plan, &resp.Diagnostics)
}

// first sets limits that Terraform did not know. It replaces none that are not in the state, but for the
// default, which is always there.
func (r *limitsResource) first(ctx context.Context, plan *limitsModel) error {
	all, err := r.Limits(ctx)
	if err != nil {
		return err
	}
	if r.kind == ofDefault {
		return r.save(ctx, plan, all.Default.Version)
	}
	now, err := r.find(ctx, plan.Of.ValueString())
	if err != nil {
		return err
	}
	if now != nil {
		return service.ErrExists
	}
	return r.save(ctx, plan, all.VersionOfNone)
}

func (r *limitsResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	state := r.load(ctx, req.State, &resp.Diagnostics)
	if resp.Diagnostics.HasError() {
		return
	}
	now, err := r.find(ctx, state.Of.ValueString())
	if err != nil {
		resp.Diagnostics.AddError("The limits cannot be read", err.Error())
		return
	}
	if now == nil {
		resp.State.RemoveResource(ctx)
		return
	}
	state.Name = keep(state.Name, now.Name, service.CleanName)
	state.MaxSystems, state.MaxCores = types.Int32Value(now.MaxSystems), types.Int32Value(now.MaxCores)
	state.MaxMemoryMiB, state.MaxDataGiB = types.Int32Value(now.MaxMemoryMiB), types.Int32Value(now.MaxDataGiB)
	state.MaxSnapshots = types.Int32PointerValue(now.MaxSnapshots)
	if !service.SameSizes(sizesOf(state.Sizes), now.Sizes) {
		state.Sizes = setOf(now.Sizes)
	}
	state.Version = types.StringValue(now.Version)
	r.store(ctx, &resp.State, state, &resp.Diagnostics)
}

func (r *limitsResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	plan, state := r.load(ctx, req.Plan, &resp.Diagnostics), r.load(ctx, req.State, &resp.Diagnostics)
	if resp.Diagnostics.HasError() {
		return
	}
	if err := r.save(ctx, &plan, state.Version.ValueString()); err != nil {
		resp.Diagnostics.AddError("The limits were not changed", err.Error())
		return
	}
	r.store(ctx, &resp.State, plan, &resp.Diagnostics)
}

func (r *limitsResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	state := r.load(ctx, req.State, &resp.Diagnostics)
	if resp.Diagnostics.HasError() {
		return
	}
	var err error
	switch of, version := state.Of.ValueString(), state.Version.ValueString(); r.kind {
	case ofGroup:
		err = r.RemoveGroupLimits(ctx, of, version)
	case ofUser:
		err = r.RemoveUserLimits(ctx, of, version)
	}
	if err != nil {
		resp.Diagnostics.AddError("The limits were not removed", err.Error())
	}
}

func (r *limitsResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	switch r.kind {
	case ofUser:
		importID(ctx, "user_id", req, resp)
	case ofGroup:
		resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("group"), req.ID)...)
	default:
		if req.ID != "default" {
			resp.Diagnostics.AddError("This is no ID to import", "The limits for everybody have the ID default.")
			return
		}
		// Something must be there for Read to be asked.
		resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("version"), "")...)
	}
}
