//! Resolve API inputs from the argument types of each annotated handler.
use super::Operation;
use crate::server::{
    extractors::{AuthUser, BaseUrl, FormOrJson, FormOrJsonRejection},
    routes::output::{Output, Unauthorized},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use axum_extra::extract::CookieJar;
use schemars::JsonSchema;
use serde_json::{Value, json};

/// An extractor contributes its inputs to the operation, if any.
pub(in crate::server::routes) trait Input {
    fn document(_: &mut Operation) {}
}

impl<T> Input for State<T> {}
impl Input for HeaderMap {}
impl Input for CookieJar {}
impl Input for BaseUrl {}

impl Input for AuthUser {
    fn document(op: &mut Operation) {
        op.security = Some(json!([{"bearer": []}, {"cookie": []}]));
        Unauthorized::document(op);
    }
}

impl<T: JsonSchema> Input for Path<T> {
    fn document(op: &mut Operation) {
        // Axum deserializes tuples in URL order. The capture names can
        // differ from the local bindings, as in /journeys/{id}/attachments.
        let names: Vec<_> = op
            .path
            .split('/')
            .filter_map(|segment| segment.strip_prefix('{')?.strip_suffix('}'))
            .collect();
        let schema = T::json_schema(op.schemas);
        let fields = schema
            .get("prefixItems")
            .and_then(Value::as_array)
            .map_or_else(|| std::slice::from_ref(schema.as_value()), Vec::as_slice);
        assert_eq!(
            names.len(),
            fields.len(),
            "Path extractor does not match {}",
            op.path
        );
        for (name, field) in names.into_iter().zip(fields) {
            op.parameters.push(json!({
                "in": "path", "name": name, "required": true, "schema": field,
            }));
        }
    }
}

impl<T: JsonSchema> Input for Query<T> {
    fn document(op: &mut Operation) {
        let schema = T::json_schema(op.schemas);
        let required = schema.get("required").and_then(Value::as_array);
        let properties = schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("query parameters must be an object");
        for (name, field) in properties {
            op.parameters.push(json!({
                "in": "query", "name": name, "schema": field,
                "required": required.is_some_and(|keys| keys.iter().any(|key| key == name)),
            }));
        }
    }
}

impl<T: JsonSchema> Input for Json<T> {
    fn document(op: &mut Operation) {
        op.request_body = Some(json!({
            "required": true,
            "content": {"application/json": {"schema": op.schemas.subschema_for::<T>()}},
        }));
    }
}

impl<T: JsonSchema> Input for FormOrJson<T> {
    fn document(op: &mut Operation) {
        FormOrJsonRejection::document(op);
        Self::body(op);
    }
}

impl<T: JsonSchema> FormOrJson<T> {
    fn body(op: &mut Operation) {
        let schema = op.schemas.subschema_for::<T>();
        op.request_body = Some(json!({"content": {
            "application/json": {"schema": schema},
            "application/x-www-form-urlencoded": {"schema": schema},
        }}));
    }
}

// Handlers with custom form redirects catch the extractor's rejection.
impl<T: JsonSchema> Input for Result<FormOrJson<T>, FormOrJsonRejection> {
    fn document(op: &mut Operation) {
        FormOrJson::<T>::body(op);
    }
}
