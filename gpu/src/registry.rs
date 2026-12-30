//! GPU contexts and live client imports, keyed by the render node.
//! A node number may be reused after hotplug. A generation never is.
use smithay::backend::{
    allocator::{
        dmabuf::{Dmabuf, WeakDmabuf},
        format::FormatSet,
    },
    drm::DrmNode,
};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RendererKey {
    pub node: DrmNode,
    pub generation: u64,
}

struct Context {
    key: RendererKey,
    sampled: FormatSet,
    imports: Vec<WeakDmabuf>,
}

#[derive(Default)]
pub struct GpuRegistry {
    next: u64,
    contexts: HashMap<DrmNode, Context>,
}

impl GpuRegistry {
    pub fn attach(&mut self, node: DrmNode, sampled: FormatSet) {
        self.next += 1;
        self.contexts.insert(
            node,
            Context {
                key: RendererKey {
                    node,
                    generation: self.next,
                },
                sampled,
                imports: Vec::new(),
            },
        );
    }

    pub fn detach(&mut self, node: DrmNode) {
        if let Some(context) = self.contexts.remove(&node) {
            for buffer in context.imports.iter().filter_map(WeakDmabuf::upgrade) {
                // The node is a routing hint. A stale hint forces Smithay to
                // return DeviceMissing instead of trying the remaining GPUs.
                if buffer.node() == Some(node) {
                    buffer.set_node(None);
                }
            }
        }
    }

    pub fn key(&self, node: DrmNode) -> Option<RendererKey> {
        self.contexts.get(&node).map(|ctx| ctx.key)
    }

    pub fn formats(&self, node: DrmNode) -> Option<&FormatSet> {
        self.contexts.get(&node).map(|ctx| &ctx.sampled)
    }

    pub fn imported(&mut self, buffer: &Dmabuf) {
        let Some(context) = buffer.node().and_then(|node| self.contexts.get_mut(&node)) else {
            return;
        };
        if context.imports.len() == context.imports.capacity() {
            context.imports.retain(|weak| !weak.is_gone());
        }
        context.imports.push(buffer.weak());
    }

    pub fn has_imports(&mut self, node: DrmNode) -> bool {
        self.contexts.get_mut(&node).is_some_and(|ctx| {
            ctx.imports.retain(|weak| !weak.is_gone());
            !ctx.imports.is_empty()
        })
    }
}
