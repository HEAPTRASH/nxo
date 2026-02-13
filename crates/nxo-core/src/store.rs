use std::collections::HashMap;

use glob_match::glob_match;
use nxo_proto::types::{ConfigSchema, Event, KeyValue};
use tokio::sync::{broadcast, RwLock};
use tracing::{debug, warn};

/// Reserved namespaces owned by the core. No client may claim these.
const RESERVED_NAMESPACES: &[&str] = &[
    "core",
    "editor",
    "buffer",
    "keymap",
    "_plugins",
    "_schema",
];

/// Subscriber filter applied to events before delivery.
#[derive(Debug, Clone)]
pub struct SubscriptionFilter {
    pub event_types: Vec<String>,
    pub key_patterns: Vec<String>,
}

impl SubscriptionFilter {
    /// Returns true if the given event passes this filter.
    pub fn matches(&self, event: &Event) -> bool {
        // If event_types is non-empty, the event type must match one.
        if !self.event_types.is_empty()
            && !self.event_types.iter().any(|t| t == &event.r#type)
        {
            return false;
        }

        // If key_patterns is non-empty, at least one data key must match a pattern.
        if !self.key_patterns.is_empty() {
            let any_key_match = event.data.iter().any(|kv| {
                self.key_patterns
                    .iter()
                    .any(|pat| glob_match(pat, &kv.key))
            });
            if !any_key_match {
                return false;
            }
        }

        true
    }
}

/// The central namespaced key-value state store.
pub struct StateStore {
    /// The actual key-value data.
    data: RwLock<HashMap<String, String>>,
    /// Namespace -> owning client_id. Empty string means core-owned.
    ownership: RwLock<HashMap<String, String>>,
    /// Registered config schemas by namespace.
    schemas: RwLock<HashMap<String, ConfigSchema>>,
    /// Broadcast channel for state change events.
    event_tx: broadcast::Sender<Event>,
}

impl StateStore {
    pub fn new(event_tx: broadcast::Sender<Event>) -> Self {
        let mut ownership = HashMap::new();
        for ns in RESERVED_NAMESPACES {
            ownership.insert(ns.to_string(), String::new()); // core-owned
        }

        Self {
            data: RwLock::new(HashMap::new()),
            ownership: RwLock::new(ownership),
            schemas: RwLock::new(HashMap::new()),
            event_tx,
        }
    }

    // -----------------------------------------------------------------------
    // Namespace management
    // -----------------------------------------------------------------------

    /// Register namespace ownership for a client. Returns an error if the
    /// namespace is already owned by a different client.
    pub async fn register_namespace(
        &self,
        namespace: &str,
        client_id: &str,
    ) -> Result<(), String> {
        let mut ownership = self.ownership.write().await;
        if let Some(owner) = ownership.get(namespace) {
            if owner != client_id {
                return Err(format!(
                    "namespace '{namespace}' already owned by '{owner}'"
                ));
            }
        }
        ownership.insert(namespace.to_string(), client_id.to_string());
        Ok(())
    }

    /// Release all namespaces owned by a client.
    pub async fn release_namespaces(&self, client_id: &str) {
        let mut ownership = self.ownership.write().await;
        ownership.retain(|_, owner| owner != client_id);
    }

    /// Check if a client owns the namespace of a given key.
    async fn check_ownership(
        &self,
        key: &str,
        client_id: &str,
    ) -> Result<(), String> {
        let namespace = key
            .split('.')
            .next()
            .ok_or_else(|| format!("invalid key: '{key}'"))?;

        let ownership = self.ownership.read().await;
        match ownership.get(namespace) {
            Some(owner) if owner == client_id || owner.is_empty() => Ok(()),
            Some(owner) => Err(format!(
                "namespace '{namespace}' owned by '{owner}', not '{client_id}'"
            )),
            // Unregistered namespace: allow if client_id matches or is core
            None => {
                if client_id.is_empty() {
                    Ok(())
                } else {
                    Err(format!(
                        "namespace '{namespace}' is not registered by client '{client_id}'"
                    ))
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // State operations
    // -----------------------------------------------------------------------

    /// Get keys matching an exact key or glob pattern.
    pub async fn get(&self, pattern: &str) -> Vec<KeyValue> {
        let data = self.data.read().await;

        // Fast path: exact key lookup (no glob metacharacters).
        if !pattern.contains('*') && !pattern.contains('?') {
            return match data.get(pattern) {
                Some(value) => vec![KeyValue {
                    key: pattern.to_string(),
                    value: value.clone(),
                }],
                None => vec![],
            };
        }

        // Glob match.
        data.iter()
            .filter(|(k, _)| glob_match(pattern, k))
            .map(|(k, v)| KeyValue {
                key: k.clone(),
                value: v.clone(),
            })
            .collect()
    }

    /// Set key-value pairs. Enforces namespace ownership.
    /// `client_id` empty string means core (bypasses ownership for reserved ns).
    pub async fn set(
        &self,
        client_id: &str,
        items: &[KeyValue],
    ) -> Result<(), String> {
        // Check ownership for all keys first.
        for kv in items {
            self.check_ownership(&kv.key, client_id).await?;
        }

        let mut data = self.data.write().await;
        let mut changed = Vec::new();
        for kv in items {
            let old = data.insert(kv.key.clone(), kv.value.clone());
            if old.as_ref() != Some(&kv.value) {
                changed.push(kv.clone());
            }
        }
        drop(data);

        // Fire change events.
        if !changed.is_empty() {
            let source = if client_id.is_empty() {
                "core".to_string()
            } else {
                client_id.to_string()
            };
            let event = Event {
                r#type: "state.changed".to_string(),
                source,
                data: changed,
            };
            let _ = self.event_tx.send(event);
        }

        Ok(())
    }

    /// Set a key-value pair from the core (bypasses ownership checks).
    pub async fn core_set(&self, key: &str, value: &str) {
        if let Err(e) = self
            .set(
                "",
                &[KeyValue {
                    key: key.to_string(),
                    value: value.to_string(),
                }],
            )
            .await
        {
            warn!("core_set failed for key '{key}': {e}");
        }
    }

    /// Delete keys. Enforces namespace ownership.
    pub async fn delete(
        &self,
        client_id: &str,
        keys: &[String],
    ) -> Result<(), String> {
        for key in keys {
            self.check_ownership(key, client_id).await?;
        }

        let mut data = self.data.write().await;
        let mut removed = Vec::new();
        for key in keys {
            if data.remove(key).is_some() {
                removed.push(KeyValue {
                    key: key.clone(),
                    value: String::new(),
                });
            }
        }
        drop(data);

        if !removed.is_empty() {
            let source = if client_id.is_empty() {
                "core".to_string()
            } else {
                client_id.to_string()
            };
            let event = Event {
                r#type: "state.changed".to_string(),
                source,
                data: removed,
            };
            let _ = self.event_tx.send(event);
        }

        Ok(())
    }

    // -----------------------------------------------------------------------
    // Config schemas
    // -----------------------------------------------------------------------

    /// Register a config schema and populate defaults into the store.
    pub async fn register_schema(&self, schema: ConfigSchema) {
        let namespace = schema.namespace.clone();
        debug!("registering config schema for namespace '{namespace}'");

        // Populate default values for options that don't already exist.
        let data = self.data.read().await;
        let mut defaults = Vec::new();
        for opt in &schema.options {
            // If the key already starts with the namespace, don't double-prefix.
            let full_key = if opt.key.starts_with(&format!("{}.", namespace)) {
                opt.key.clone()
            } else {
                format!("{}.{}", namespace, opt.key)
            };
            if !data.contains_key(&full_key) && !opt.default_value.is_empty() {
                defaults.push(KeyValue {
                    key: full_key,
                    value: opt.default_value.clone(),
                });
            }
        }
        drop(data);

        // Write defaults as core.
        if !defaults.is_empty() {
            let mut data = self.data.write().await;
            for kv in &defaults {
                data.insert(kv.key.clone(), kv.value.clone());
            }
        }

        // Store the schema.
        let mut schemas = self.schemas.write().await;
        schemas.insert(namespace.clone(), schema.clone());
        drop(schemas);

        // Also serialize schema into `_schema.*` keys so it's queryable via Get.
        let schema_json = serde_json::to_string(&schema).unwrap_or_default();
        let mut data = self.data.write().await;
        data.insert(format!("_schema.{}", namespace), schema_json);
    }

    /// Get all registered config schemas.
    #[allow(dead_code)]
    pub async fn get_schemas(&self) -> Vec<ConfigSchema> {
        let schemas = self.schemas.read().await;
        schemas.values().cloned().collect()
    }

    /// Subscribe to the event broadcast channel.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.event_tx.subscribe()
    }

    /// Get a reference to the event sender.
    #[allow(dead_code)]
    pub fn event_tx(&self) -> &broadcast::Sender<Event> {
        &self.event_tx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_store() -> StateStore {
        let (tx, _) = broadcast::channel(256);
        StateStore::new(tx)
    }

    #[tokio::test]
    async fn test_core_set_and_get() {
        let store = make_store();
        store.core_set("editor.mode", "normal").await;
        let items = store.get("editor.mode").await;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].value, "normal");
    }

    #[tokio::test]
    async fn test_glob_get() {
        let store = make_store();
        store.core_set("editor.mode", "normal").await;
        store.core_set("editor.theme", "gruvbox").await;
        store.core_set("buffer.1.path", "/tmp/foo").await;

        let items = store.get("editor.*").await;
        assert_eq!(items.len(), 2);
    }

    #[tokio::test]
    async fn test_namespace_ownership() {
        let store = make_store();
        store
            .register_namespace("lsp", "client-1")
            .await
            .unwrap();

        // client-1 can set in lsp namespace
        let result = store
            .set(
                "client-1",
                &[KeyValue {
                    key: "lsp.server".to_string(),
                    value: "rust-analyzer".to_string(),
                }],
            )
            .await;
        assert!(result.is_ok());

        // client-2 cannot
        let result = store
            .set(
                "client-2",
                &[KeyValue {
                    key: "lsp.other".to_string(),
                    value: "x".to_string(),
                }],
            )
            .await;
        assert!(result.is_err());
    }
}
