use super::error::ToolError;
use super::name::ToolName;
use super::schema::Schema;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolSpec {
    name: ToolName,
    description: String,
    schema: Schema,
}

impl ToolSpec {
    pub fn new(name: &str, description: &str, schema_json: &str) -> Result<Self, ToolError> {
        let name_checked = ToolName::new(name)?;
        let schema = Schema::parse(name, schema_json)?;
        Ok(Self {
            name: name_checked,
            description: description.to_owned(),
            schema,
        })
    }

    #[must_use]
    pub fn name(&self) -> &ToolName {
        &self.name
    }

    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    #[must_use]
    pub fn schema(&self) -> &Schema {
        &self.schema
    }
}
