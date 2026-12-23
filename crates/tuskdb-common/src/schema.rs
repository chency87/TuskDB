//! Check entry properties against the JSON schema of their kind.

use serde_json::Value;
use thiserror::Error;

/// The registered schema is not a valid JSON schema.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("invalid JSON schema: {0}")]
pub struct InvalidSchema(String);

/// A compiled schema, reusable for any number of entries.
pub struct Checker(jsonschema::Validator);

impl Checker {
    /// Compile a schema. References to other documents are not followed.
    ///
    /// # Errors
    ///
    /// Returns InvalidSchema if the value is not a schema.
    pub fn new(schema: &Value) -> Result<Self, InvalidSchema> {
        jsonschema::validator_for(schema)
            .map(Self)
            .map_err(|error| InvalidSchema(error.to_string()))
    }

    /// Describe every rule the properties break, with the place of each.
    pub fn violations(&self, properties: &Value) -> Vec<String> {
        self.0
            .iter_errors(properties)
            .map(|error| match error.instance_path().as_str() {
                "" => error.to_string(),
                path => format!("{path}: {error}"),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn violations_name_the_field() {
        let checker = Checker::new(&json!({
            "type": "object",
            "properties": {"country": {"type": "string"}},
            "required": ["domain"]
        }))
        .expect("valid schema");
        assert!(checker.violations(&json!({"domain": "energy"})).is_empty());
        let found = checker.violations(&json!({"country": 7}));
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|text| text.starts_with("/country: ")));
        assert!(found.iter().any(|text| text.contains("domain")));
    }

    #[test]
    fn a_broken_schema_is_reported() {
        assert!(Checker::new(&json!({"type": "no such type"})).is_err());
    }
}
