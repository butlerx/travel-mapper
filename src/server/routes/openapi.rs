//! Build the `OpenAPI` 3.1 document alongside the router. Schemars collects
//! shared definitions across all operations, including nested types.
mod input;

use super::{ApiRoute, MultiFormatResponse};
use crate::server::{APP_NAME, AppState};
use axum::{
    Router,
    http::{StatusCode, header},
    response::Html,
    routing::get,
};
pub(super) use input::Input;
use schemars::{JsonSchema, SchemaGenerator, generate::SchemaSettings};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt::Write};

pub(super) struct Spec {
    schemas: SchemaGenerator,
    paths: Value,
}

impl Spec {
    pub(super) fn new() -> Self {
        Self {
            schemas: SchemaSettings::draft2020_12()
                .with(|settings| {
                    settings.definitions_path = "/components/schemas".into();
                    settings.meta_schema = None;
                })
                .into_generator(),
            paths: json!({}),
        }
    }

    pub(super) fn operation(&mut self, route: &ApiRoute) {
        let module = route.module.rsplit("::").next().expect("module name");
        let mut op = Operation {
            schemas: &mut self.schemas,
            id: format!("{}_{module}_{}", route.method, route.handler),
            path: route.path,
            tags: [route.tag],
            summary: route.summary,
            description: route.description,
            parameters: Vec::new(),
            security: None,
            request_body: None,
            responses: BTreeMap::new(),
        };
        (route.docs)(&mut op);
        self.paths[route.path][route.method] = json!(op);
    }

    pub(super) fn docs_routes(mut self) -> Router<AppState> {
        let tags = [
            ("health", "Health check"),
            ("journeys", "Travel journey queries"),
            ("sync", "TripIt sync"),
            ("trips", "User trip grouping and assignments"),
            ("auth", "Authentication and API keys"),
            ("tripit", "TripIt OAuth integration"),
            ("stats", "Aggregated travel statistics"),
            ("settings", "Account settings"),
            ("feed", "Calendar ICS feed"),
            ("share", "Public shareable stats pages"),
            ("attachments", "Photo and document attachments for journeys"),
            ("enrichments", "Status enrichment records for journeys"),
            ("airports", "Airport IATA code reference lookups"),
            ("stations", "UK CRS station code reference lookups"),
            ("rail", "Rail operator and GTFS-RT feed discovery"),
        ]
        .map(|(name, description)| json!({ "name": name, "description": description }));
        let document = json!({
            "openapi": "3.1.0",
            "info": {
                "title": APP_NAME,
                "summary": env!("CARGO_PKG_DESCRIPTION"),
                "version": env!("CARGO_PKG_VERSION"),
            },
            "tags": tags,
            "paths": self.paths,
            "components": {
                "schemas": self.schemas.take_definitions(true),
                "securitySchemes": {
                    "bearer": { "type": "http", "scheme": "bearer", "description": "API key passed as Bearer token" },
                    "cookie": { "type": "apiKey", "in": "cookie", "name": "session_id", "description": "Session cookie from login" }
                }
            }
        });
        let body = axum::body::Bytes::from(document.to_string());
        Router::new()
            .route(
                "/openapi.json",
                get(move || async move { ([(header::CONTENT_TYPE, "application/json")], body) }),
            )
            .route(
                "/docs",
                get(|| async { Html(include_str!("../../../static/docs.html")) }),
            )
    }
}

/// Metadata for one handler, combining Rustdoc prose and typed details.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Operation<'a> {
    #[serde(skip)]
    schemas: &'a mut SchemaGenerator,
    #[serde(rename = "operationId")]
    id: String,
    #[serde(skip)]
    path: &'static str,
    tags: [&'static str; 1],
    summary: &'static str,
    #[serde(skip_serializing_if = "str::is_empty")]
    description: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    parameters: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    security: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_body: Option<Value>,
    responses: BTreeMap<u16, Value>,
}

impl Operation<'_> {
    pub(super) fn html(&mut self) {
        let response = self
            .responses
            .get_mut(&200)
            .expect("HTML requires an OK response");
        if response["content"].get("text/html").is_none() {
            response["content"]["text/html"] = json!({"schema": {"type": "string"}});
        }
    }

    pub(super) fn body_too_large(&mut self) {
        self.responses.insert(
            413,
            json!({
                "description": "Payload Too Large",
                "content": {"text/plain": {"schema": {"type": "string"}}}
            }),
        );
    }

    fn content<T: JsonSchema>(&mut self, status: u16) -> &mut Value {
        let description = StatusCode::from_u16(status).expect("valid HTTP status");
        let response = self.responses.entry(status).or_default();
        *response = json!({
            "description": description.canonical_reason().unwrap_or("Response"),
            "content": {"application/json": {"schema": self.schemas.subschema_for::<T>()}},
        });
        &mut response["content"]
    }

    pub(super) fn json<T: JsonSchema>(&mut self, status: u16) {
        self.content::<T>(status);
    }

    pub(super) fn formats<T: MultiFormatResponse + JsonSchema>(&mut self, status: u16) {
        add_examples::<T>(self.content::<T>(status));
    }

    pub(super) fn list<T: MultiFormatResponse + JsonSchema>(&mut self) {
        add_examples::<T>(self.content::<Vec<T>>(200));
    }

    pub(super) fn no_content(&mut self) {
        self.responses
            .insert(204, json!({"description": "No Content"}));
    }

    pub(super) fn redirect(&mut self, status: u16, description: &str) {
        self.responses.insert(
            status,
            json!({
                "description": description,
                "headers": {"Location": {"schema": {"type": "string", "format": "uri-reference"}}},
            }),
        );
    }

    pub(super) fn file(&mut self) {
        self.responses.insert(
            200,
            json!({
                "description": "File content",
                "content": {"application/octet-stream": {}},
            }),
        );
    }
}

fn add_examples<T: MultiFormatResponse>(content: &mut Value) {
    let sample = T::default();
    let row: Vec<String> = sample
        .csv_row()
        .into_iter()
        .map(|v| {
            if v.is_empty() {
                "string".to_string()
            } else {
                v
            }
        })
        .collect();

    let csv_example = {
        let mut lines = T::CSV_HEADERS.join(",");
        lines.push('\n');
        lines.push_str(&row.join(","));
        lines.push('\n');
        lines
    };

    let html_example = {
        let ths: String = T::CSV_HEADERS.iter().fold(String::new(), |mut acc, h| {
            let _ = write!(acc, "<th>{h}</th>");
            acc
        });
        let tds: String = row.iter().fold(String::new(), |mut acc, c| {
            let _ = write!(acc, "<td>{c}</td>");
            acc
        });
        format!("<table><thead><tr>{ths}</tr></thead><tbody><tr>{tds}</tr></tbody></table>")
    };

    content["text/csv"] = json!({"schema": {"type": "string"}, "example": csv_example});
    content["text/html"] = json!({"schema": {"type": "string"}, "example": html_example});
}

#[cfg(test)]
mod tests {
    use crate::server::{
        create_router,
        test_helpers::{body_text, test_app_state, test_pool},
    };
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode, header},
    };
    use serde_json::{Value, json};
    use std::collections::HashSet;
    use tower::ServiceExt;

    async fn get(app: &Router, path: &str, media: &str) -> String {
        let response = app
            .clone()
            .oneshot(
                Request::get(path)
                    .body(Body::empty())
                    .expect("valid request"),
            )
            .await
            .expect("router is infallible");
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert!(
            response.headers()[header::CONTENT_TYPE]
                .to_str()
                .expect("ASCII content type")
                .starts_with(media),
            "{path}"
        );
        body_text(response).await
    }

    async fn document() -> Value {
        let app = create_router(test_app_state(test_pool().await));
        serde_json::from_str(&get(&app, "/openapi.json", "application/json").await)
            .expect("OpenAPI JSON")
    }

    #[tokio::test]
    async fn typed_returns_cover_alternative_successes_redirects_and_errors() {
        let doc = document().await;
        let paths = &doc["paths"];
        let sync = &paths["/sync"]["post"]["responses"];
        for (status, schema) in [("200", "SyncResponse"), ("202", "SyncQueuedResponse")] {
            assert_eq!(
                sync[status]["content"]["application/json"]["schema"]["$ref"],
                format!("#/components/schemas/{schema}")
            );
        }
        for status in ["409", "429", "500"] {
            assert_eq!(
                sync[status]["content"]["application/json"]["schema"]["$ref"],
                "#/components/schemas/ErrorResponse"
            );
        }

        let register = &paths["/auth/register"]["post"]["responses"];
        assert_eq!(
            register["201"]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/AuthResponse"
        );
        assert!(register["303"]["headers"]["Location"].is_object());
        assert!(register["403"].is_object());
        assert!(register["413"]["content"]["text/plain"].is_object());

        let delete = &paths["/auth/api-keys/{id}"]["delete"]["responses"];
        assert!(delete["204"].is_object());
        assert!(delete["204"].get("content").is_none());
        let settings = &paths["/settings"]["get"]["responses"]["200"]["content"];
        assert!(settings["text/html"].is_object());
        assert!(settings["application/json"].is_object());
        assert!(settings.get("text/csv").is_none());
    }

    fn check_references(doc: &Value, value: &Value) {
        match value {
            Value::Object(object) => {
                if let Some(reference) = object.get("$ref") {
                    let pointer = reference
                        .as_str()
                        .and_then(|s| s.strip_prefix('#'))
                        .expect("local reference");
                    assert!(doc.pointer(pointer).is_some(), "unresolved {pointer}");
                }
                for child in object.values() {
                    check_references(doc, child);
                }
            }
            Value::Array(values) => {
                for child in values {
                    check_references(doc, child);
                }
            }
            _ => {}
        }
    }

    #[tokio::test]
    async fn every_operation_has_unique_id_matching_path_parameters_and_resolved_schemas() {
        let doc = document().await;
        assert_eq!(doc["openapi"], "3.1.0");
        check_references(&doc, &doc);
        let mut ids = HashSet::new();
        for (path, methods) in doc["paths"].as_object().expect("paths") {
            let names: HashSet<_> = path
                .split('/')
                .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
                .collect();
            for (method, op) in methods.as_object().expect("methods") {
                assert!(
                    ids.insert(op["operationId"].as_str().expect("operation ID")),
                    "{method} {path}"
                );
                assert!(
                    op["summary"].as_str().is_some_and(|s| !s.trim().is_empty()),
                    "missing Rustdoc summary for {method} {path}"
                );
                let params: HashSet<_> = op["parameters"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|p| p["in"] == "path")
                    .map(|p| {
                        assert_eq!(p["required"], true);
                        p["name"].as_str().expect("path parameter")
                    })
                    .collect();
                assert_eq!(names, params, "{method} {path}");
                assert!(
                    op["responses"]
                        .as_object()
                        .expect("responses")
                        .keys()
                        .any(|s| s.starts_with(['2', '3'])),
                    "{method} {path}"
                );
            }
        }
        // Keep the original API covered without maintaining a second route table.
        assert!(ids.len() >= 51);
    }

    #[tokio::test]
    async fn rustdoc_supplies_operation_prose_and_schema_field_descriptions() {
        let doc = document().await;
        let operation = &doc["paths"]["/journeys/{id}/enrichments"]["get"];
        assert_eq!(operation["summary"], "List enrichments for a journey.");
        assert_eq!(
            operation["description"],
            "Returns status records from each provider.\n\nPass `?include_raw=true` to include the original provider JSON."
        );
        let login = &doc["components"]["schemas"]["LoginRequest"];
        assert_eq!(
            login["properties"]["username"]["description"],
            "Account username."
        );
    }

    #[tokio::test]
    async fn infers_tags_paths_and_form_schemas_from_the_route_and_extractors() {
        let doc = document().await;
        let paths = &doc["paths"];
        assert_eq!(paths["/auth/login"]["post"]["tags"], json!(["auth"]));
        assert_eq!(paths["/auth/tripit"]["put"]["tags"], json!(["tripit"]));
        let download = &paths["/journeys/{id}/attachments/{attachment_id}"]["get"];
        assert_eq!(download["tags"], json!(["attachments"]));
        for (index, name) in ["id", "attachment_id"].into_iter().enumerate() {
            let param = &download["parameters"][index];
            assert_eq!(param["name"], name);
            assert_eq!(param["schema"]["type"], "integer");
        }
        let airport = &paths["/airports/{iata}"]["get"];
        assert_eq!(airport["parameters"][0]["schema"]["type"], "string");
        assert!(airport.get("security").is_none());
        let trip = &paths["/trips"]["post"];
        let content = &trip["requestBody"]["content"];
        assert_eq!(
            content["application/json"],
            content["application/x-www-form-urlencoded"]
        );
        assert_eq!(
            content["application/json"]["schema"]["$ref"],
            "#/components/schemas/CreateTripRequest"
        );
        assert!(trip["responses"]["401"].is_object());
    }

    #[tokio::test]
    async fn documents_inputs_security_formats_and_aliases() {
        let doc = document().await;
        let paths = &doc["paths"];
        let login = &paths["/auth/login"]["post"];
        assert!(login.get("security").is_none());
        let content = &login["requestBody"]["content"];
        assert_eq!(
            content["application/json"],
            content["application/x-www-form-urlencoded"]
        );
        assert_eq!(
            content["application/json"]["schema"]["$ref"],
            "#/components/schemas/LoginRequest"
        );
        let credentials = &paths["/auth/tripit"]["put"]["requestBody"];
        assert_eq!(credentials["required"], true);
        assert_eq!(
            credentials["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/TripItCredentialsRequest"
        );
        let journeys = &paths["/journeys"]["get"];
        assert_eq!(
            journeys["security"],
            json!([{"bearer": []}, {"cookie": []}])
        );
        assert_eq!(
            doc["components"]["securitySchemes"]["cookie"]["name"],
            "session_id"
        );
        assert!(
            journeys["parameters"]
                .as_array()
                .expect("journey filters")
                .iter()
                .any(|p| p["name"] == "type" && p["in"] == "query" && p["required"] == false)
        );
        assert_eq!(
            paths["/stations/lookup"]["get"]["parameters"][0]["required"],
            true
        );
        let response = &journeys["responses"]["200"]["content"];
        assert_eq!(
            response["application/json"]["schema"]["items"]["$ref"],
            "#/components/schemas/JourneyResponse"
        );
        for media in ["text/csv", "text/html"] {
            assert!(response[media]["example"].is_string());
        }
        let trip = &paths["/trips/{id}"];
        for method in ["get", "put", "post", "delete"] {
            assert!(trip[method].is_object());
        }
        for (path, status) in [
            ("/auth/tripit/connect", "307"),
            ("/auth/tripit/callback", "303"),
        ] {
            assert!(paths[path]["get"]["responses"][status]["headers"]["Location"].is_object());
        }
    }

    #[tokio::test]
    async fn handler_attribute_registers_both_methods_with_axum_and_openapi() {
        let app = create_router(test_app_state(test_pool().await));
        let doc: Value =
            serde_json::from_str(&get(&app, "/openapi.json", "application/json").await)
                .expect("OpenAPI JSON");
        let trip = &doc["paths"]["/trips/{id}"];
        for method in ["put", "post"] {
            assert_eq!(
                trip[method]["operationId"],
                format!("{method}_trips_update_handler")
            );
            let request = Request::builder()
                .method(method.to_ascii_uppercase().as_str())
                .uri("/trips/1")
                .body(Body::empty())
                .expect("valid request");
            let response = app
                .clone()
                .oneshot(request)
                .await
                .expect("router is infallible");
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{method}");
        }
        for field in ["summary", "description", "requestBody"] {
            assert_eq!(trip["put"][field], trip["post"][field]);
        }
    }

    #[tokio::test]
    async fn swagger_ui_uses_local_assets_and_the_served_document() {
        let app = create_router(test_app_state(test_pool().await));
        let html = get(&app, "/docs", "text/html").await;
        for (path, media, marker) in [
            (
                "/static/js/docs.js",
                "application/javascript",
                "/openapi.json",
            ),
            (
                "/static/swagger-ui-bundle.js",
                "application/javascript",
                "SwaggerUIBundle",
            ),
            ("/static/swagger-ui.css", "text/css", ".swagger-ui"),
        ] {
            assert!(html.contains(path));
            assert!(get(&app, path, media).await.contains(marker));
        }
    }
}
