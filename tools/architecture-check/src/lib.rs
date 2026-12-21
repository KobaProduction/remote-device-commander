//! Checks Cargo's resolved dependency graph against the repository layer policy.

use std::fmt;

/// A metadata or architecture-policy failure.
#[derive(Debug)]
pub struct CheckError {
    details: Vec<String>,
}

impl fmt::Display for CheckError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.details.join("\n"))
    }
}

impl std::error::Error for CheckError {}

#[derive(serde::Deserialize)]
struct Metadata {
    workspace_root: String,
    workspace_members: Vec<String>,
    packages: Vec<Package>,
    resolve: Option<Resolution>,
}

#[derive(serde::Deserialize)]
struct Package {
    id: String,
    name: String,
    source: Option<String>,
    manifest_path: String,
    metadata: serde_json::Value,
}

#[derive(serde::Deserialize)]
struct Resolution {
    nodes: Vec<Node>,
}

#[derive(serde::Deserialize)]
struct Node {
    id: String,
    deps: Vec<Dependency>,
}

#[derive(serde::Deserialize)]
struct Dependency {
    pkg: String,
    dep_kinds: Vec<KindRecord>,
}

#[derive(serde::Deserialize)]
struct KindRecord {
    kind: Option<String>,
    target: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Service {
    Client,
    Server,
    Shared,
    Build,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Layer {
    Domain,
    Application,
    Adapters,
    Runtime,
    Wire,
    Tool,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Role {
    service: Service,
    layer: Layer,
    #[serde(default)]
    test_dependencies: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Normal,
    Build,
    Dev,
}

struct Edge {
    to: String,
    kind: Kind,
    target: Option<String>,
}

struct Graph {
    packages: std::collections::BTreeMap<String, Package>,
    roles: std::collections::BTreeMap<String, Role>,
    edges: std::collections::BTreeMap<String, Vec<Edge>>,
}

fn failure(code: &str, detail: impl fmt::Display) -> CheckError {
    CheckError {
        details: vec![format!("[{code}] {detail}")],
    }
}

fn role_path_matches(root: &str, package: &Package, role: &Role) -> bool {
    let root = root.replace('\\', "/");
    let manifest = package.manifest_path.replace('\\', "/");
    // Cargo workspaces are now service-owned. Resolve each service workspace
    // against the common repository boundary before applying the role policy.
    let repository_root = [
        "/services/client",
        "/services/server",
        "/shared/protocol/wire",
        "/tools/architecture-check",
    ]
    .iter()
    .find_map(|suffix| root.strip_suffix(suffix))
    .unwrap_or(&root);
    let prefix = format!("{}/", repository_root.trim_end_matches('/'));
    let Some(relative) = manifest.strip_prefix(&prefix) else {
        return false;
    };
    if relative.split('/').any(|part| matches!(part, "." | "..")) {
        return false;
    }
    match (role.service, role.layer) {
        (Service::Shared, Layer::Wire) => relative.starts_with("shared/protocol/"),
        (Service::Build, Layer::Tool) => relative.starts_with("tools/"),
        (Service::Client | Service::Server, layer) => {
            service_layer_path(relative, role.service, layer)
        }
        _ => false,
    }
}

fn service_layer_path(path: &str, service: Service, layer: Layer) -> bool {
    let service_name = match service {
        Service::Client => "client",
        Service::Server => "server",
        _ => return false,
    };
    let layer_name = match layer {
        Layer::Domain => "domain",
        Layer::Application => "application",
        Layer::Adapters => "adapters",
        Layer::Runtime => "runtime",
        _ => return false,
    };
    let base = format!("services/{service_name}");
    (layer == Layer::Runtime && path == format!("{base}/Cargo.toml"))
        || path.starts_with(&format!("{base}/src/{layer_name}/"))
}

fn classify(root: &str, package: &Package) -> Result<Role, CheckError> {
    let value = package.metadata.get("rdc").ok_or_else(|| {
        failure(
            "missing-role",
            format!("{} needs package.metadata.rdc", package.name),
        )
    })?;
    let role: Role = serde_json::from_value(value.clone())
        .map_err(|error| failure("role", format!("{}: {error}", package.name)))?;
    if !role_path_matches(root, package, &role) {
        return Err(failure("role-path", &package.name));
    }
    Ok(role)
}

fn kind(record: &KindRecord) -> Result<Kind, CheckError> {
    match record.kind.as_deref() {
        None => Ok(Kind::Normal),
        Some("build") => Ok(Kind::Build),
        Some("dev") => Ok(Kind::Dev),
        Some(other) => Err(failure(
            "metadata",
            format!("unknown dependency kind {other}"),
        )),
    }
}

impl Graph {
    fn new(metadata: Metadata) -> Result<Self, CheckError> {
        let resolution = metadata.resolve.ok_or_else(|| {
            failure(
                "metadata",
                "complete resolve graph required; do not use --no-deps",
            )
        })?;
        if metadata.workspace_members.is_empty() {
            return Err(failure("metadata", "workspace has no members"));
        }
        let mut packages = std::collections::BTreeMap::new();
        let mut roles = std::collections::BTreeMap::new();
        for package in metadata.packages {
            if package.source.is_none() {
                roles.insert(
                    package.id.clone(),
                    classify(&metadata.workspace_root, &package)?,
                );
            }
            if packages.insert(package.id.clone(), package).is_some() {
                return Err(failure("metadata", "duplicate package ID"));
            }
        }
        for id in metadata.workspace_members {
            if !roles.contains_key(&id) {
                return Err(failure(
                    "metadata",
                    "workspace member missing classified local package",
                ));
            }
        }
        let mut graph = Self {
            packages,
            roles,
            edges: std::collections::BTreeMap::new(),
        };
        graph.load_edges(resolution)?;
        Ok(graph)
    }

    fn load_edges(&mut self, resolution: Resolution) -> Result<(), CheckError> {
        for node in resolution.nodes {
            if !self.packages.contains_key(&node.id) || self.edges.contains_key(&node.id) {
                return Err(failure("metadata", "unknown or duplicate resolve node"));
            }
            let mut edges = Vec::new();
            for dependency in node.deps {
                self.load_dependency(&dependency, &mut edges)?;
            }
            self.edges.insert(node.id, edges);
        }
        if self.edges.len() != self.packages.len() {
            return Err(failure("metadata", "resolve graph omits packages"));
        }
        Ok(())
    }

    fn load_dependency(
        &self,
        dependency: &Dependency,
        edges: &mut Vec<Edge>,
    ) -> Result<(), CheckError> {
        if !self.packages.contains_key(&dependency.pkg) || dependency.dep_kinds.is_empty() {
            return Err(failure(
                "metadata",
                "missing dependency package/kind evidence",
            ));
        }
        for record in &dependency.dep_kinds {
            edges.push(Edge {
                to: dependency.pkg.clone(),
                kind: kind(record)?,
                target: record.target.clone(),
            });
        }
        Ok(())
    }

    fn label(&self, id: &str) -> String {
        self.packages
            .get(id)
            .map_or_else(|| id.to_owned(), |package| package.name.clone())
    }

    fn direct_failures(&self) -> Vec<String> {
        let mut failures = Vec::new();
        for (id, role) in &self.roles {
            for edge in self.edges.get(id).into_iter().flatten() {
                if let Some(code) = self.edge_failure(role, edge) {
                    failures.push(format!(
                        "[{code}] {} -> {} ({})",
                        self.label(id),
                        self.label(&edge.to),
                        edge.target.as_deref().unwrap_or("all targets")
                    ));
                }
            }
        }
        failures
    }

    fn edge_failure(&self, from: &Role, edge: &Edge) -> Option<&'static str> {
        if let Some(to) = self.roles.get(&edge.to) {
            return (!layer_edge_allowed(from, to)).then_some("layer-edge");
        }
        (!external_allowed(from, edge.kind, &self.label(&edge.to))).then_some("external-edge")
    }

    fn reachable(&self, start: &str, include_build: bool) -> std::collections::BTreeSet<String> {
        let mut seen = std::collections::BTreeSet::new();
        let mut pending = vec![start.to_owned()];
        while let Some(id) = pending.pop() {
            for edge in self.edges.get(&id).into_iter().flatten() {
                if edge.kind == Kind::Dev || (edge.kind == Kind::Build && !include_build) {
                    continue;
                }
                if seen.insert(edge.to.clone()) {
                    pending.push(edge.to.clone());
                }
            }
        }
        seen
    }

    fn transitive_failures(&self, include_client_from_combined_graph: bool) -> Vec<String> {
        let mut failures = Vec::new();
        for (id, role) in &self.roles {
            let inner = matches!(role.layer, Layer::Domain | Layer::Application);
            for dependency in self.reachable(id, inner) {
                let name = self.label(&dependency);
                if inner && forbidden_inner(&name) {
                    failures.push(format!(
                        "[inner-transitive] {} reaches {name}",
                        self.label(id)
                    ));
                }
                if include_client_from_combined_graph
                    && role.service == Service::Client
                    && forbidden_client(&name)
                {
                    failures.push(format!(
                        "[client-transitive] {} reaches {name}",
                        self.label(id)
                    ));
                }
            }
        }
        failures
    }

    fn cycle_from(
        &self,
        id: &str,
        active: &mut std::collections::BTreeSet<String>,
        done: &mut std::collections::BTreeSet<String>,
    ) -> bool {
        if active.contains(id) {
            return true;
        }
        if !done.insert(id.to_owned()) {
            return false;
        }
        active.insert(id.to_owned());
        let found = self
            .edges
            .get(id)
            .into_iter()
            .flatten()
            .filter(|edge| self.roles.contains_key(&edge.to))
            .any(|edge| self.cycle_from(&edge.to, active, done));
        active.remove(id);
        found
    }

    fn has_cycle(&self) -> bool {
        let mut done = std::collections::BTreeSet::new();
        self.roles
            .keys()
            .any(|id| self.cycle_from(id, &mut std::collections::BTreeSet::new(), &mut done))
    }
}

fn layer_edge_allowed(from: &Role, to: &Role) -> bool {
    if from.layer == Layer::Tool {
        return true;
    }
    if to.service == Service::Shared && to.layer == Layer::Wire {
        return matches!(from.layer, Layer::Adapters | Layer::Runtime | Layer::Wire);
    }
    if from.service != to.service {
        return false;
    }
    match from.layer {
        Layer::Domain | Layer::Application => to.layer == Layer::Domain,
        Layer::Adapters => matches!(
            to.layer,
            Layer::Domain | Layer::Application | Layer::Adapters
        ),
        Layer::Runtime => matches!(
            to.layer,
            Layer::Domain | Layer::Application | Layer::Adapters | Layer::Runtime
        ),
        Layer::Wire | Layer::Tool => false,
    }
}

fn external_allowed(role: &Role, kind: Kind, name: &str) -> bool {
    if kind == Kind::Dev {
        return role
            .test_dependencies
            .get(name)
            .is_some_and(|reason| !reason.trim().is_empty());
    }
    match role.layer {
        Layer::Domain => matches!(name, "uuid" | "thiserror"),
        Layer::Application => matches!(name, "uuid" | "thiserror" | "async-trait"),
        Layer::Wire if kind == Kind::Build => matches!(name, "prost-build" | "protoc-bin-vendored"),
        Layer::Wire => matches!(name, "prost" | "prost-types" | "bytes"),
        Layer::Adapters | Layer::Runtime | Layer::Tool => true,
    }
}

fn forbidden_client(name: &str) -> bool {
    [
        "axum",
        "rmcp",
        "sea-orm",
        "sqlx",
        "openidconnect",
        "oauth2",
        "keycloak",
        "zitadel",
    ]
    .iter()
    .any(|prefix| name == *prefix || name.starts_with(&format!("{prefix}-")))
}

fn forbidden_inner(name: &str) -> bool {
    forbidden_client(name)
        || [
            "tokio",
            "tonic",
            "tower",
            "hyper",
            "http",
            "reqwest",
            "prost",
            "serde_json",
            "tungstenite",
            "opentelemetry",
            "tracing",
            "rusqlite",
            "libsqlite3",
            "sqlite",
            "postgres",
            "sea-query",
            "diesel",
            "r2d2",
        ]
        .iter()
        .any(|prefix| infrastructure_family(name, prefix))
}

fn infrastructure_family(name: &str, prefix: &str) -> bool {
    name == prefix
        || name
            .strip_prefix(prefix)
            .is_some_and(|suffix| suffix.starts_with(['-', '_']))
}

/// Validates a complete Cargo metadata document and returns the first-party count.
///
/// Direct inner-layer dependencies use narrow allowlists. Transitive checks reject
/// infrastructure rather than harmless macro/support dependencies. Dependency IDs
/// are opaque; aliases never replace the resolved package identity.
///
/// # Errors
/// Returns an error for incomplete metadata or a violated repository boundary.
fn check_metadata_json_impl(
    input: &str,
    check_global_client_dependencies: bool,
) -> Result<usize, CheckError> {
    let metadata: Metadata =
        serde_json::from_str(input).map_err(|error| failure("metadata", error))?;
    let graph = Graph::new(metadata)?;
    let mut details = graph.direct_failures();
    details.extend(graph.transitive_failures(check_global_client_dependencies));
    if graph.has_cycle() {
        details.push("[cycle] first-party dependency cycle".to_owned());
    }
    details.sort();
    details.dedup();
    if details.is_empty() {
        Ok(graph.roles.len())
    } else {
        Err(CheckError { details })
    }
}

/// Validates Cargo metadata and a separately resolved client-only dependency tree.
///
/// Cargo metadata merges enabled features across workspace members, so its
/// all-feature graph can contain server-only transitive dependencies that
/// are absent from independently built client artifacts. Direct first-party
/// edges and inner-layer isolation remain checked on the full metadata graph;
/// the independent client tree is required to prove client runtime isolation.
///
/// # Errors
/// Rejects malformed/missing client tree evidence, forbidden client dependencies,
/// or any other workspace architecture-policy violation.
pub fn check_metadata_json_with_client_tree(
    input: &str,
    client_tree: &str,
) -> Result<usize, CheckError> {
    let count = check_metadata_json_impl(input, false)?;
    let mut names = std::collections::BTreeSet::new();
    for line in client_tree.lines().filter(|line| !line.trim().is_empty()) {
        let (name, rest) = line
            .split_once(" v")
            .ok_or_else(|| failure("client-tree", "malformed client tree package entry"))?;
        if name.is_empty() || rest.is_empty() {
            return Err(failure(
                "client-tree",
                "incomplete client tree package entry",
            ));
        }
        names.insert(name);
    }
    if !names.contains("remote-device-commander") {
        return Err(failure(
            "client-tree",
            "client runtime package missing from independent graph",
        ));
    }
    if let Some(forbidden) = names.into_iter().find(|name| forbidden_client(name)) {
        return Err(failure(
            "client-transitive",
            format!("remote-device-commander reaches {forbidden}"),
        ));
    }
    Ok(count)
}

/// Validates a complete Cargo metadata document, using its combined graph.
///
/// This is the strict fixture-checking API, preserving negative graph tests.
/// Actual workspace checking must additionally use an independently resolved
/// client-only tree to avoid false positives from cross-package feature union.
///
/// # Errors
/// Rejects any forbidden or malformed dependency relationship.
pub fn check_metadata_json(input: &str) -> Result<usize, CheckError> {
    check_metadata_json_impl(input, true)
}
