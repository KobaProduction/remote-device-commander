//! Behavior fixtures for Cargo graph policy enforcement.

use rdc_architecture_check::{check_metadata_json, check_metadata_json_with_client_tree};
use serde_json::{Value, json};

type Edge<'a> = (&'a str, &'a str, Option<&'a str>, Option<&'a str>);

fn local(name: &str, path: &str, service: &str, layer: &str) -> Value {
    json!({
        "id": name, "name": name, "source": null,
        "manifest_path": format!("/workspace/{path}/Cargo.toml"),
        "metadata": {"rdc": {"service": service, "layer": layer}}
    })
}

fn external(name: &str) -> Value {
    json!({
        "id": name, "name": name, "source": "registry+https://example.invalid/index",
        "manifest_path": format!("/registry/{name}/Cargo.toml"), "metadata": null
    })
}

fn fixture(packages: &[Value], edges: &[Edge<'_>]) -> String {
    let nodes: Vec<Value> = packages
        .iter()
        .map(|package| {
            let id = package["id"].as_str().unwrap_or_default();
            let deps: Vec<Value> = edges
                .iter()
                .filter(|edge| edge.0 == id)
                .map(|edge| {
                    json!({"name": "renamed_alias", "pkg": edge.1,
                "dep_kinds": [{"kind": edge.2, "target": edge.3}]})
                })
                .collect();
            json!({"id": id, "deps": deps})
        })
        .collect();
    let members: Vec<Value> = packages
        .iter()
        .filter(|p| p["source"].is_null())
        .map(|p| p["id"].clone())
        .collect();
    json!({"workspace_root": "/workspace", "workspace_members": members,
        "packages": packages, "resolve": {"nodes": nodes}})
    .to_string()
}

fn reject(input: &str, code: &str) {
    match check_metadata_json(input) {
        Err(error) => assert!(error.to_string().contains(code), "{error}"),
        Ok(count) => panic!("invalid graph accepted ({count} packages): expected {code}"),
    }
}

#[test]
fn accepts_isolated_domain_with_uuid() {
    let input = fixture(
        &[
            local("domain", "services/client/src/domain", "client", "domain"),
            external("uuid"),
        ],
        &[("domain", "uuid", None, None)],
    );
    assert!(matches!(check_metadata_json(&input), Ok(1)));
}

#[test]
fn rejects_missing_first_party_role() {
    let mut package = local("domain", "services/client/src/domain", "client", "domain");
    package["metadata"] = Value::Null;
    reject(&fixture(&[package], &[]), "missing-role");
}

#[test]
fn rejects_role_that_disagrees_with_path() {
    let package = local("domain", "services/client/src/domain", "server", "domain");
    reject(&fixture(&[package], &[]), "role-path");
}

#[test]
fn rejects_reverse_layer_dependency() {
    let packages = vec![
        local(
            "application",
            "services/server/src/application",
            "server",
            "application",
        ),
        local(
            "adapters",
            "services/server/src/adapters",
            "server",
            "adapters",
        ),
    ];
    reject(
        &fixture(&packages, &[("application", "adapters", None, None)]),
        "layer-edge",
    );
}

#[test]
fn rejects_cross_service_domain_dependency() {
    let packages = vec![
        local(
            "application",
            "services/server/src/application",
            "server",
            "application",
        ),
        local("domain", "services/client/src/domain", "client", "domain"),
    ];
    reject(
        &fixture(&packages, &[("application", "domain", None, None)]),
        "layer-edge",
    );
}

#[test]
fn rejects_renamed_direct_infrastructure_dependency() {
    let packages = vec![
        local("domain", "services/client/src/domain", "client", "domain"),
        external("tokio"),
    ];
    reject(
        &fixture(&packages, &[("domain", "tokio", None, None)]),
        "external-edge",
    );
}

#[test]
fn rejects_infrastructure_hidden_behind_allowed_dependency() {
    let packages = vec![
        local("domain", "services/client/src/domain", "client", "domain"),
        external("uuid"),
        external("tokio"),
    ];
    reject(
        &fixture(
            &packages,
            &[
                ("domain", "uuid", None, None),
                ("uuid", "tokio", None, None),
            ],
        ),
        "inner-transitive",
    );
}

#[test]
fn rejects_target_specific_build_edge_even_when_dev_is_justified() {
    let mut domain = local("domain", "services/client/src/domain", "client", "domain");
    domain["metadata"]["rdc"]["test_dependencies"] = json!({"tokio": "test executor only"});
    let packages = vec![domain, external("tokio")];
    reject(
        &fixture(
            &packages,
            &[("domain", "tokio", Some("build"), Some("cfg(windows)"))],
        ),
        "external-edge",
    );
}

#[test]
fn rejects_server_stack_transitively_in_client_runtime() {
    let packages = vec![
        local("client", "services/client", "client", "runtime"),
        external("bridge"),
        external("sea-orm"),
    ];
    reject(
        &fixture(
            &packages,
            &[
                ("client", "bridge", None, None),
                ("bridge", "sea-orm", None, None),
            ],
        ),
        "client-transitive",
    );
}

#[test]
fn accepts_wire_build_dependencies_but_not_runtime_codegen() {
    let packages = vec![
        local("wire", "shared/protocol/wire", "shared", "wire"),
        external("prost"),
        external("prost-build"),
    ];
    let good = fixture(
        &packages,
        &[
            ("wire", "prost", None, None),
            ("wire", "prost-build", Some("build"), None),
        ],
    );
    assert!(matches!(check_metadata_json(&good), Ok(1)));
    reject(
        &fixture(&packages, &[("wire", "prost-build", None, None)]),
        "external-edge",
    );
}

#[test]
fn rejects_unjustified_dev_dependency() {
    let packages = vec![
        local("domain", "services/client/src/domain", "client", "domain"),
        external("tokio"),
    ];
    reject(
        &fixture(&packages, &[("domain", "tokio", Some("dev"), None)]),
        "external-edge",
    );
}

#[test]
fn rejects_incomplete_graph_and_cycles() {
    reject(
        r#"{"workspace_root":"/workspace","workspace_members":[],"packages":[],"resolve":null}"#,
        "metadata",
    );
    let packages = vec![
        local("a", "services/client/src/adapters/a", "client", "adapters"),
        local("b", "services/client/src/adapters/b", "client", "adapters"),
    ];
    reject(
        &fixture(&packages, &[("a", "b", None, None), ("b", "a", None, None)]),
        "cycle",
    );
}

#[test]
fn rejects_target_specific_normal_edge() {
    let packages = [
        local("domain", "services/client/src/domain", "client", "domain"),
        external("tokio"),
    ];
    reject(
        &fixture(&packages, &[("domain", "tokio", None, Some("cfg(unix)"))]),
        "external-edge",
    );
}

#[test]
fn explicit_dev_justification_does_not_authorize_normal_edge() {
    let mut domain = local("domain", "services/client/src/domain", "client", "domain");
    domain["metadata"]["rdc"]["test_dependencies"] = json!({"tokio": "test executor only"});
    let packages = [domain, external("tokio")];
    let dev = fixture(&packages, &[("domain", "tokio", Some("dev"), None)]);
    assert!(matches!(check_metadata_json(&dev), Ok(1)));
    reject(
        &fixture(&packages, &[("domain", "tokio", None, None)]),
        "external-edge",
    );
}

#[test]
fn permits_pure_uuid_support_feature_unification() {
    let packages = [
        local("domain", "services/client/src/domain", "client", "domain"),
        external("uuid"),
        external("serde"),
    ];
    let input = fixture(
        &packages,
        &[
            ("domain", "uuid", None, None),
            ("uuid", "serde", None, None),
        ],
    );
    assert!(matches!(check_metadata_json(&input), Ok(1)));
}

#[test]
fn rejects_local_package_outside_declared_workspace() {
    let mut package = local("outside", "services/client/src/domain", "client", "domain");
    package["manifest_path"] = json!("/somewhere/else/Cargo.toml");
    reject(&fixture(&[package], &[]), "role-path");
}

#[test]
fn runtime_and_adapter_dev_dependencies_need_reasons() {
    for (layer, path) in [
        ("runtime", "services/client"),
        ("adapters", "services/client/src/adapters"),
    ] {
        let packages = [local("client", path, "client", layer), external("sea-orm")];
        reject(
            &fixture(&packages, &[("client", "sea-orm", Some("dev"), None)]),
            "external-edge",
        );
    }
}

#[test]
fn inner_layers_reject_all_selected_infrastructure_families_transitively() {
    for dependency in [
        "opentelemetry_sdk",
        "opentelemetry-otlp",
        "tungstenite",
        "http",
        "rusqlite",
        "libsqlite3-sys",
    ] {
        let packages = [
            local("domain", "services/client/src/domain", "client", "domain"),
            external("uuid"),
            external(dependency),
        ];
        reject(
            &fixture(
                &packages,
                &[
                    ("domain", "uuid", None, None),
                    ("uuid", dependency, None, None),
                ],
            ),
            "inner-transitive",
        );
    }
}

#[test]
fn isolated_client_tree_rejects_real_server_deps_without_combined_feature_false_positives() {
    let packages = [
        local(
            "remote-device-commander",
            "services/client",
            "client",
            "runtime",
        ),
        external("tonic"),
        external("axum"),
    ];
    let combined = fixture(
        &packages,
        &[
            ("remote-device-commander", "tonic", None, None),
            ("tonic", "axum", None, None),
        ],
    );
    reject(&combined, "client-transitive");
    let isolated = "remote-device-commander v0.1.0\ntonic v0.14.9\n";
    assert!(matches!(
        check_metadata_json_with_client_tree(&combined, isolated),
        Ok(1)
    ));
    let bad_tree = "remote-device-commander v0.1.0\ntonic v0.14.9\naxum v0.8.9\n";
    assert!(matches!(
        check_metadata_json_with_client_tree(&combined, bad_tree),
        Err(error) if error.to_string().contains("client-transitive")
    ));
    let missing = "tonic v0.14.9\n";
    assert!(matches!(
        check_metadata_json_with_client_tree(&combined, missing),
        Err(error) if error.to_string().contains("client-tree")
    ));
}
