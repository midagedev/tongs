//! `ToolSpec`: a tool's name, description and parameter schema, fixed bytes within a session (design §7.1, §7.6).

use super::error::ToolError;
use super::name::ToolName;
use super::schema::Schema;

/// What the model is told about a tool. The three parts are kept as written and never re-rendered, so a session's
/// header carries the same bytes every time it is built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolSpec {
    name: ToolName,
    description: String,
    schema: Schema,
}

impl ToolSpec {
    /// A spec from a name, a description and the parameter schema as JSON text.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadToolName`] for a name outside the rule; [`ToolError::BadSchema`] for a schema that does not
    /// parse or is malformed.
    pub fn new(name: &str, description: &str, schema_json: &str) -> Result<Self, ToolError> {
        let name_checked = ToolName::new(name)?;
        let schema = Schema::parse(name, schema_json)?;
        Ok(Self {
            name: name_checked,
            description: description.to_owned(),
            schema,
        })
    }

    /// The tool's name.
    #[must_use]
    pub fn name(&self) -> &ToolName {
        &self.name
    }

    /// The description the model reads.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The parameter schema.
    #[must_use]
    pub fn schema(&self) -> &Schema {
        &self.schema
    }
}
