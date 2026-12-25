package provider

import (
	"context"
	"errors"
	"fmt"
	"regexp"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/hashicorp/terraform-plugin-framework/attr"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/schema/validator"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

// checked is a validator that asks a function. Its error must not quote the value.
type checked func(string) error

func (checked) Description(context.Context) string           { return "" }
func (c checked) MarkdownDescription(context.Context) string { return "" }

func (c checked) ValidateString(_ context.Context, req validator.StringRequest, resp *validator.StringResponse) {
	if req.ConfigValue.IsNull() || req.ConfigValue.IsUnknown() {
		return
	}
	if err := c(req.ConfigValue.ValueString()); err != nil {
		resp.Diagnostics.AddAttributeError(req.Path, "This value will not do", err.Error())
	}
}

// text is what the service takes as a name or a group.
func text(most int) checked {
	return func(value string) error {
		if strings.TrimSpace(value) == "" || strings.ContainsFunc(value, unicode.IsControl) ||
			utf8.RuneCountInString(value) > most {
			return fmt.Errorf("It must be 1 to %d characters, not blank and without control characters.", most)
		}
		return nil
	}
}

var idForm = regexp.MustCompile(`^[0-9A-Fa-f]{8}(-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}$`)

func isID(value string) error {
	if !idForm.MatchString(value) {
		return errors.New("It must be an ID, such as 00000000-0000-0000-0000-000000000000.")
	}
	return nil
}

func oneOf(values ...string) checked {
	return func(value string) error {
		for _, one := range values {
			if value == one {
				return nil
			}
		}
		return errors.New("It must be one of: " + strings.Join(values, ", ") + ".")
	}
}

// from is a validator for a number that must be from `least` to `most`.
type from struct{ least, most int32 }

func (f from) Description(context.Context) string {
	return fmt.Sprintf("from %d to %d", f.least, f.most)
}
func (f from) MarkdownDescription(ctx context.Context) string { return f.Description(ctx) }

func (f from) ValidateInt32(ctx context.Context, req validator.Int32Request, resp *validator.Int32Response) {
	value := req.ConfigValue
	if !value.IsNull() && !value.IsUnknown() && (value.ValueInt32() < f.least || value.ValueInt32() > f.most) {
		resp.Diagnostics.AddAttributeError(req.Path, "This value will not do", "It must be "+f.Description(ctx)+".")
	}
}

type ids struct{}

func (ids) Description(context.Context) string         { return "IDs" }
func (ids) MarkdownDescription(context.Context) string { return "IDs" }

func (ids) ValidateSet(_ context.Context, req validator.SetRequest, resp *validator.SetResponse) {
	for _, element := range req.ConfigValue.Elements() {
		value, _ := element.(types.String)
		if !value.IsUnknown() && isID(value.ValueString()) != nil {
			resp.Diagnostics.AddAttributeError(req.Path, "This value will not do", "It must hold only IDs of sizes.")
			return
		}
	}
}

// keep is what the state has, if the service only writes it in another way, and else what the service has.
func keep(state types.String, now *string, clean func(string) string) types.String {
	if now != nil && !state.IsNull() && clean(state.ValueString()) == *now {
		return state
	}
	return types.StringPointerValue(now)
}

func sizesOf(set types.Set) []string {
	if set.IsNull() {
		return nil
	}
	sizes := make([]string, 0, len(set.Elements()))
	for _, element := range set.Elements() {
		if value, ok := element.(types.String); ok {
			sizes = append(sizes, value.ValueString())
		}
	}
	return sizes
}

func setOf(sizes []string) types.Set {
	if sizes == nil {
		return types.SetNull(types.StringType)
	}
	elements := make([]attr.Value, len(sizes))
	for n, size := range sizes {
		elements[n] = types.StringValue(size)
	}
	return types.SetValueMust(types.StringType, elements)
}

// Attributes that several resources have.

func idAttribute() schema.StringAttribute {
	return schema.StringAttribute{
		Computed:      true,
		PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
	}
}

func versionAttribute() schema.StringAttribute {
	return schema.StringAttribute{
		Computed: true,
		Description: "Which state of it Terraform knows. A change is refused if it is another one by then. Empty if " +
			"somebody changed it right after Terraform did.",
	}
}
