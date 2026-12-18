//! Read-only portable registry discovery, shared by the assistant and MCP.
//! OURS: null is unknown metadata, not an empty option list or execution promise.
use narwhal_command_core::{
    catalog::{Catalog, HostFacts},
    protocol::{OptionKind, Value as DefaultValue},
};
use serde_json::{Map, Value, json};

pub const MAX_BYTES: usize = 32_768;

pub fn schema() -> Value {
    json!({"type":"object","properties":{"cursor":{"type":"string","minLength":1,"maxLength":256},"limit":{"type":"integer","minimum":1,"maximum":32}},"required":["limit"],"additionalProperties":false})
}

fn registry() -> Catalog {
    Catalog::build(&HostFacts::default())
}

fn request(args: &Map<String, Value>, catalog: &Catalog) -> Result<(usize, usize), &'static str> {
    if args.keys().any(|key| key != "cursor" && key != "limit") {
        return Err("invalid_arguments");
    }
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .filter(|n| (1..=32).contains(n))
        .ok_or("invalid_arguments")? as usize;
    let start = match args.get("cursor") {
        None => 0,
        Some(value) => {
            let key = value
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .ok_or("invalid_arguments")?;
            catalog
                .entries()
                .iter()
                .position(|entry| entry.key == key)
                .ok_or("invalid_arguments")?
        }
    };
    Ok((start, limit))
}

pub fn validate(args: &Map<String, Value>) -> Result<(), &'static str> {
    request(args, &registry()).map(|_| ())
}

fn entry(catalog: &Catalog, entry: &narwhal_command_core::catalog::Entry) -> Value {
    let options = catalog.descriptor(entry).map(|descriptor| descriptor.options.iter().map(|option| {
        let (kind, allowed) = match &option.kind {
            OptionKind::Mode => ("mode", Value::Null),
            OptionKind::Toggle => ("toggle", Value::Null),
            OptionKind::Enum(values) => ("enum", json!(values)),
            OptionKind::NumberValue => ("number", Value::Null),
            OptionKind::TextValue => ("text", Value::Null),
        };
        let default = match &option.default {
            None => Value::Null,
            Some(DefaultValue::Bool(value)) => json!(value),
            Some(DefaultValue::Number(value)) => json!(value),
            Some(DefaultValue::Text(value)) => json!(value),
        };
        json!({"name":option.name,"type":kind,"allowed_values":allowed,"range":null,"default":default})
    }).collect::<Vec<_>>());
    let aliases: Vec<_> = catalog
        .aliases()
        .iter()
        .filter(|alias| alias.command.eq_ignore_ascii_case(&entry.key))
        .map(|alias| json!({"name":alias.name,"macro":alias.macro_text}))
        .collect();
    json!({"key":entry.key,"name":entry.name,"provider":entry.provider.module(),"aliases":aliases,"description":null,"options_described":options.is_some(),"options":options,"model_action":null})
}

pub fn read(args: &Map<String, Value>) -> Result<Value, &'static str> {
    read_with_budget(args, MAX_BYTES)
}

fn read_with_budget(args: &Map<String, Value>, budget: usize) -> Result<Value, &'static str> {
    let catalog = registry();
    let (start, limit) = request(args, &catalog)?;
    let end = catalog.entries().len().min(start + limit);
    let mut rows: Vec<Value> = catalog.entries()[start..end]
        .iter()
        .map(|e| entry(&catalog, e))
        .collect();
    loop {
        let next = start + rows.len();
        let value = json!({"schema":"narwhal.commands.v1","source":"portable_command_core_registry","execution_available":false,"total":catalog.entries().len(),"entries":rows,"next_cursor":catalog.entries().get(next).map(|e| &e.key)});
        if value.to_string().len() <= budget {
            return Ok(value);
        }
        if rows.len() <= 1 {
            return Err("page_byte_budget_exceeded");
        }
        rows.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_command_core::{catalog::NATIVE, engine::CommandId};

    #[test]
    fn registry_count_native_descriptors_and_host_unknowns() {
        let catalog = registry();
        let mut args = json!({"limit":32}).as_object().unwrap().clone();
        let mut rows = Vec::new();
        loop {
            let page = read(&args).unwrap();
            assert!(page.to_string().len() <= MAX_BYTES);
            assert_eq!(page["total"], catalog.entries().len());
            assert!(page["entries"].as_array().unwrap().len() <= 32);
            rows.extend(page["entries"].as_array().unwrap().clone());
            if page["next_cursor"].is_null() {
                break;
            }
            args.insert("cursor".into(), page["next_cursor"].clone());
        }
        assert_eq!(rows.len(), catalog.entries().len());
        for (row, source) in rows.iter().zip(catalog.entries()) {
            assert_eq!(row["key"], source.key);
            assert_eq!(row["name"], source.name);
            assert_eq!(row["provider"], source.provider.module());
            assert!(row["model_action"].is_null());
        }
        for raw in 1..=27 {
            let id = CommandId::from_raw(raw).unwrap();
            let (_, key, _) = NATIVE
                .iter()
                .find(|(_, _, candidate)| *candidate == id)
                .unwrap();
            let row = rows.iter().find(|row| row["key"] == *key).unwrap();
            assert_eq!(row["options_described"], true, "{key}");
            let options = row["options"].as_array().unwrap();
            let descriptor = id.descriptor();
            assert_eq!(options.len(), descriptor.options.len(), "{key}");
            for (actual, expected) in options.iter().zip(&descriptor.options) {
                assert_eq!(actual["name"], expected.name);
                let expected_type = match expected.kind {
                    OptionKind::Mode => "mode",
                    OptionKind::Toggle => "toggle",
                    OptionKind::Enum(_) => "enum",
                    OptionKind::NumberValue => "number",
                    OptionKind::TextValue => "text",
                };
                assert_eq!(actual["type"], expected_type);
                if let OptionKind::Enum(values) = &expected.kind {
                    assert_eq!(actual["allowed_values"], json!(values));
                }
                match &expected.default {
                    Some(DefaultValue::Bool(value)) => assert_eq!(actual["default"], *value),
                    Some(DefaultValue::Number(value)) => assert_eq!(actual["default"], *value),
                    Some(DefaultValue::Text(value)) => assert_eq!(actual["default"], *value),
                    None => assert!(actual["default"].is_null()),
                }
                assert!(actual["range"].is_null());
            }
        }
        let host = rows
            .iter()
            .find(|row| !NATIVE.iter().any(|(_, key, _)| row["key"] == *key))
            .unwrap();
        assert_eq!(host["options_described"], false);
        assert!(host["options"].is_null());
        assert!(
            rows.iter()
                .any(|row| !row["aliases"].as_array().unwrap().is_empty())
        );
    }

    #[test]
    fn safe_bounds_and_shared_registration() {
        for args in [
            json!({}),
            json!({"limit":33}),
            json!({"limit":0}),
            json!({"limit":1,"cursor":"unknown"}),
            json!({"limit":1,"cursor":null}),
            json!({"limit":1,"execute":true}),
            json!({"limit":1.5}),
        ] {
            assert_eq!(read(args.as_object().unwrap()), Err("invalid_arguments"));
        }
        let args = json!({"limit":32}).as_object().unwrap().clone();
        assert_eq!(read_with_budget(&args, 1), Err("page_byte_budget_exceeded"));
        let page = read_with_budget(&args, 2000).unwrap();
        assert!(page.to_string().len() <= 2000);
        assert!(!page["next_cursor"].is_null());
        assert_eq!(
            crate::catalog::canonical("narwhal_commands"),
            Some("narwhal.commands")
        );
        assert_eq!(crate::catalog::schema("narwhal.commands"), schema());
        assert!(crate::catalog::validate_read("narwhal.commands", &args).is_ok());
        assert!(crate::catalog::agent_definition("narwhal_commands").is_some());
        let manifest = crate::capability_manifest::manifest(
            &crate::capability_manifest::ManifestRequest::metadata_only(),
        )
        .unwrap();
        let command = manifest["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "narwhal_commands")
            .unwrap();
        assert_eq!(command["read_only"], true);
        assert_eq!(command["host_admitted"], true);
        assert_eq!(command["requires_local_review"], false);
        assert_eq!(command["blockers"], json!([]));
    }
}
