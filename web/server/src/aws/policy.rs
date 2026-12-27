//! What temporary credentials may do: the chosen models, and nothing else.

use serde_json::{json, Value};

use super::{Model, Region};

/// The most characters that AWS takes.
pub const MOST: usize = 2048;

/// The session policy for these models. The credentials can do what both it and the user or role
/// in AWS allow. It is never longer than [`MOST`] for what [`Model::parse`] lets through, of
/// which there can be two.
///
/// `rightsForBedrock` in static/backends.js writes the same rights for people to copy to AWS:
/// change both, and tests/bedrock-rights.json.
pub fn session_policy(region: &Region, models: &[Model]) -> String {
    let partition = region.partition().as_str();
    let at = region.as_str();
    let (mut profiles, mut themselves) = (Vec::new(), Vec::new());
    for model in models {
        let (list, arn) = match model {
            Model::Itself(name) => (
                &mut themselves,
                format!("arn:{partition}:bedrock:{at}::foundation-model/{name}"),
            ),
            // One that is known by its name only is in whatever account the credentials are.
            Model::Profile { account, id } => {
                let account = account.as_deref().unwrap_or("*");
                (
                    &mut profiles,
                    format!("arn:{partition}:bedrock:{at}:{account}:{id}"),
                )
            }
        };
        if !list.contains(&arn) {
            list.push(arn);
        }
    }
    // Claude Code lists the profiles at its start, and counts what a conversation holds. The
    // first shows names. The second is free, says a number, and is asked of a model without its
    // profile, so it cannot be tied to one, only to the region.
    let mut statements = vec![
        allow(json!("bedrock:ListInferenceProfiles"), json!("*")),
        allow(
            json!("bedrock:CountTokens"),
            json!(format!("arn:{partition}:bedrock:{at}::foundation-model/*")),
        ),
    ];
    let invoke = json!([
        "bedrock:InvokeModel",
        "bedrock:InvokeModelWithResponseStream"
    ]);
    if !themselves.is_empty() {
        statements.push(allow(invoke.clone(), json!(themselves)));
    }
    if !profiles.is_empty() {
        // Bedrock also asks for the model, in each region that a profile leads to. For a global
        // one the region is empty, and AWS does not say whether `*` is good for that.
        let models =
            ["*", ""].map(|at| format!("arn:{partition}:bedrock:{at}::foundation-model/*"));
        let mut models = allow(invoke, json!(models));
        models["Condition"] = json!({ "ArnLike": { "bedrock:InferenceProfileArn": profiles } });
        statements.push(models);
        let actions = json!([
            "bedrock:InvokeModel",
            "bedrock:InvokeModelWithResponseStream",
            "bedrock:GetInferenceProfile"
        ]);
        statements.push(allow(actions, json!(profiles)));
    }
    json!({ "Version": "2012-10-17", "Statement": statements }).to_string()
}

fn allow(actions: Value, resources: Value) -> Value {
    json!({ "Effect": "Allow", "Action": actions, "Resource": resources })
}
