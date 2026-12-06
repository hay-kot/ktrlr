use serde_json::Value;

/// Maps what a script returned to the messages on each of its `outputs` ports.
/// `null` drops the message. An object goes to port 0. An array maps element `i` to port `i`, and an element is a message,
/// an array of messages, or `null`. A message is an object.
pub fn route(returned: Value, outputs: usize) -> Result<Vec<Vec<Value>>, String> {
    let mut ports: Vec<Vec<Value>> = vec![Vec::new(); outputs];
    match returned {
        Value::Null => {}
        Value::Object(_) => ports[0].push(returned),
        Value::Array(elements) => {
            if elements.len() > outputs {
                return Err(format!("returned {} ports, but the node has {outputs} {}", elements.len(), if outputs == 1 { "output" } else { "outputs" }));
            }
            for (port, element) in elements.into_iter().enumerate() {
                match element {
                    Value::Null => {}
                    Value::Object(_) => ports[port].push(element),
                    Value::Array(messages) => {
                        for message in messages {
                            match message {
                                Value::Null => {}
                                Value::Object(_) => ports[port].push(message),
                                other => return Err(format!("port {port} holds {}: a message is an object", kind(&other))),
                            }
                        }
                    }
                    other => return Err(format!("port {port} is {}: give a message, an array of messages or null", kind(&other))),
                }
            }
        }
        other => return Err(format!("returned {}: return a message, an array of ports, or null", kind(&other))),
    }
    Ok(ports)
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn null_drops_an_object_goes_to_port_zero_and_an_array_maps_by_index() {
        assert_eq!(route(Value::Null, 2).unwrap(), vec![Vec::<Value>::new(), vec![]]);
        assert_eq!(route(json!({"a": 1}), 2).unwrap(), vec![vec![json!({"a": 1})], vec![]]);
        let ports = route(json!([null, [{"a": 1}, {"a": 2}, null]]), 3).unwrap();
        assert_eq!(ports, vec![vec![], vec![json!({"a": 1}), json!({"a": 2})], vec![]]);
        assert_eq!(route(json!([{"a": 1}]), 3).unwrap()[0], vec![json!({"a": 1})]);
    }

    #[test]
    fn what_does_not_fit_the_contract_is_an_error_that_says_why() {
        assert!(route(json!([{}, {}, {}]), 2).unwrap_err().contains("3 ports"));
        assert!(route(json!(5), 1).unwrap_err().contains("a number"));
        assert!(route(json!("x"), 1).unwrap_err().contains("a string"));
        assert!(route(json!([5]), 1).unwrap_err().contains("port 0"));
        assert!(route(json!([[1]]), 1).unwrap_err().contains("an object"));
    }
}
