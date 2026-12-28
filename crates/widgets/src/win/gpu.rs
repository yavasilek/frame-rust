//! Graphics load from the kernel's per-engine running times, as Task Manager counts it: the
//! busiest engine of any adapter. The performance counter library gives the same figure but holds
//! several megabytes for it.

use std::time::Instant;

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTERINFO, D3DKMT_CLOSEADAPTER, D3DKMT_ENUMADAPTERS2, D3DKMT_QUERYSTATISTICS,
    D3DKMT_QUERYSTATISTICS_0, D3DKMT_QUERYSTATISTICS_ADAPTER, D3DKMT_QUERYSTATISTICS_NODE,
    D3DKMT_QUERYSTATISTICS_QUERY_NODE, D3DKMTCloseAdapter, D3DKMTEnumAdapters2,
    D3DKMTQueryStatistics,
};
use windows::Win32::Foundation::LUID;

/// Engines read per adapter; real ones have a few dozen at most.
const MAX_NODES: u32 = 64;

/// One engine and its running time, in 100 ns units, when last read.
struct Node {
    adapter: LUID,
    id: u32,
    ran: i64,
}

pub struct Gpu {
    nodes: Vec<Node>,
    read: Instant,
    listed: Instant,
    samples: u32,
}

fn query(adapter: LUID) -> D3DKMT_QUERYSTATISTICS {
    D3DKMT_QUERYSTATISTICS {
        AdapterLuid: adapter,
        ..Default::default()
    }
}

fn running_time(adapter: LUID, id: u32) -> Option<i64> {
    let mut statistics = query(adapter);
    statistics.Type = D3DKMT_QUERYSTATISTICS_NODE;
    statistics.Anonymous = D3DKMT_QUERYSTATISTICS_0 {
        QueryNode: D3DKMT_QUERYSTATISTICS_QUERY_NODE { NodeId: id },
    };
    // SAFETY: a filled-in query; on success the node member of the result union is written.
    unsafe {
        if D3DKMTQueryStatistics(&statistics).is_err() {
            return None;
        }
        Some(
            statistics
                .QueryResult
                .NodeInformation
                .GlobalInformation
                .RunningTime,
        )
    }
}

/// Every engine of every adapter.
fn nodes() -> Vec<Node> {
    let mut list = D3DKMT_ENUMADAPTERS2::default();
    let mut adapters = [D3DKMT_ADAPTERINFO::default(); 16];
    list.NumAdapters = adapters.len() as u32;
    list.pAdapters = adapters.as_mut_ptr();
    // SAFETY: `pAdapters` holds `NumAdapters` entries, and each opened handle is closed below.
    if unsafe { D3DKMTEnumAdapters2(&mut list) }.is_err() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for info in &adapters[..(list.NumAdapters as usize).min(adapters.len())] {
        let close = D3DKMT_CLOSEADAPTER {
            hAdapter: info.hAdapter,
        };
        let mut statistics = query(info.AdapterLuid);
        statistics.Type = D3DKMT_QUERYSTATISTICS_ADAPTER;
        // SAFETY: a filled-in query; on success the adapter member of the result union is
        // written. The handle was opened by the enumeration.
        let count = unsafe {
            let count = if D3DKMTQueryStatistics(&statistics).is_ok() {
                statistics.QueryResult.AdapterInformation.NodeCount
            } else {
                0
            };
            let _ = D3DKMTCloseAdapter(&close);
            count
        };
        for id in 0..count.min(MAX_NODES) {
            if let Some(ran) = running_time(info.AdapterLuid, id) {
                found.push(Node {
                    adapter: info.AdapterLuid,
                    id,
                    ran,
                });
            }
        }
    }
    found
}

impl Gpu {
    #[must_use]
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            nodes: nodes(),
            read: now,
            listed: now,
            samples: 0,
        }
    }

    /// Load since the last call, 0 to 100.
    pub fn sample(&mut self) -> Option<f64> {
        let now = Instant::now();
        // In 100 ns units, like the running times.
        let span = (now - self.read).as_secs_f64() * 1e7;
        self.read = now;
        // Adapters come and go with docks and driver updates.
        if (now - self.listed).as_secs() >= 60 || self.nodes.is_empty() {
            self.listed = now;
            self.nodes = nodes();
            return None;
        }
        self.samples = self.samples.wrapping_add(1);
        let mut busiest: f64 = 0.0;
        for node in &mut self.nodes {
            // Half of a card's engines are never used, and each costs a call: those are
            // looked at now and then only.
            if node.ran == 0 && !self.samples.is_multiple_of(8) {
                continue;
            }
            let ran = running_time(node.adapter, node.id)?;
            // An engine seen running for the first time has no earlier reading to compare.
            if node.ran != 0 {
                busiest = busiest.max(ran.saturating_sub(node.ran) as f64 / span.max(1.0));
            }
            node.ran = ran;
        }
        Some((busiest * 100.0).clamp(0.0, 100.0))
    }
}

impl Default for Gpu {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engines_are_listed_and_read() {
        let started = Instant::now();
        let mut gpu = Gpu::new();
        let listing = started.elapsed();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let started = Instant::now();
        let load = gpu.sample();
        println!(
            "{} engines, listed in {listing:?}, read in {:?}: {load:?}",
            gpu.nodes.len(),
            started.elapsed()
        );
        assert!(load.is_none_or(|l| (0.0..=100.0).contains(&l)));
    }
}
