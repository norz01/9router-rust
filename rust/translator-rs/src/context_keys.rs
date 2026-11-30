//! Context key types for the translator's context-keyed values.

use std::any::Any;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ContextKey {
    ClientFormat,
    ResponsesBridge,
    CustomToolNames,
    RequestedModel,
    UsageCapture,
    StreamSessionKey,
    StreamPromptEstimate,
}

/// A context with arbitrary key-value storage.
/// Mirrors Go's context.Context for the translator's context-keyed values.
#[derive(Debug, Default)]
pub struct Context {
    pub values: std::collections::HashMap<ContextKey, Box<dyn Any + Send + Sync>>,
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, key: ContextKey, value: Box<dyn Any + Send + Sync>) {
        self.values.insert(key, value);
    }

    pub fn get(&self, key: &ContextKey) -> Option<&Box<dyn Any + Send + Sync>> {
        self.values.get(key)
    }
}

/// Downcast helper: get a typed value from context.
pub fn context_get<T: Clone + Any + Send + Sync>(ctx: &Context, key: ContextKey) -> Option<T> {
    ctx.get(&key).and_then(|v| v.downcast_ref::<T>()).cloned()
}

/// Set a typed value into context.
pub fn context_set<T: Any + Send + Sync>(ctx: &mut Context, key: ContextKey, value: T) {
    ctx.insert(key, Box::new(value) as Box<dyn Any + Send + Sync>);
}
