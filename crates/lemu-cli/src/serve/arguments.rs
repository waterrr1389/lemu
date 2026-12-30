//! The parameters of a call, checked while they are read.

use super::tools::Tool;
use crate::load::Target;
use crate::number;
use serde_json::{Map, Value};

pub struct Arguments(Map<String, Value>);

impl Arguments {
    /// Refuses names that the tool does not know: something would be left out
    /// without the caller noticing.
    pub fn new<C: Target>(tool: &Tool<C>, given: Map<String, Value>) -> Result<Self, String> {
        let known = (tool.parameters)();
        for name in given.keys() {
            if known.get(name).is_none() {
                let known = known.as_object().into_iter().flat_map(Map::keys);
                let known: Vec<_> = known.map(String::as_str).collect();
                let known = known.join(", ");
                return Err(format!(
                    "`{}` has no parameter `{name}`; it has: {known}",
                    tool.name
                ));
            }
        }
        for name in tool.required {
            if given.get(*name).is_none_or(Value::is_null) {
                return Err(format!("`{}` needs the parameter `{name}`", tool.name));
            }
        }
        Ok(Self(given))
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name).filter(|value| !value.is_null())
    }

    pub fn text(&self, name: &str) -> Result<Option<&str>, String> {
        let value = self.get(name).map(|value| {
            let text = value.as_str();
            text.ok_or_else(|| format!("`{name}` is a string, not {value}"))
        });
        value.transpose()
    }

    pub fn flag(&self, name: &str) -> Result<bool, String> {
        self.get(name).map_or(Ok(false), |value| {
            let flag = value.as_bool();
            flag.ok_or_else(|| format!("`{name}` is true or false, not {value}"))
        })
    }

    /// A count as a number, or in the notation of the command line: `"10M"`.
    pub fn count(&self, name: &str) -> Result<Option<u64>, String> {
        let value = self.get(name).map(|value| match value {
            Value::String(text) => number::count(text).map_err(|e| format!("`{name}`: {e}")),
            _ => value
                .as_u64()
                .ok_or_else(|| format!("`{name}` is a count, not {value}")),
        });
        value.transpose()
    }

    /// An expression, which may be given as a plain number.
    pub fn expression(&self, name: &str) -> Result<Option<String>, String> {
        let value = self.get(name);
        value.map(|value| expression(name, value)).transpose()
    }

    /// A list, or a single item in its place.
    pub fn expressions(&self, name: &str) -> Result<Vec<String>, String> {
        match self.get(name) {
            None => Ok(vec![]),
            Some(Value::Array(items)) => items.iter().map(|item| expression(name, item)).collect(),
            Some(item) => Ok(vec![expression(name, item)?]),
        }
    }
}

pub fn expression(name: &str, value: &Value) -> Result<String, String> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) if !number.is_f64() => Ok(number.to_string()),
        _ => Err(format!(
            "`{name}` takes expressions or numbers, not {value}"
        )),
    }
}
