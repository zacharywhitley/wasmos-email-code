//! Static cost vector (Phase 5.4).
//!
//! `CostVector` scales to signed 64-bit integers so the Phase 8 CP-SAT
//! backend can consume costs without re-scaling. Negative deltas mean
//! improvement. Phase 5 populates these with placeholder weights;
//! Phase 11 calibration replaces them with benchmark-driven numbers.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CostVector {
    pub latency: i64,
    pub throughput: i64,
    pub startup: i64,
    pub code_size: i64,
    pub memory: i64,
    pub allocations: i64,
    pub boundary_crossings: i64,
    pub canonical_abi_ops: i64,
    pub indirect_calls: i64,
    pub compile_cost: i64,
}

impl CostVector {
    pub fn zero() -> Self {
        Self::default()
    }

    pub fn add(mut self, other: CostVector) -> Self {
        self.latency += other.latency;
        self.throughput += other.throughput;
        self.startup += other.startup;
        self.code_size += other.code_size;
        self.memory += other.memory;
        self.allocations += other.allocations;
        self.boundary_crossings += other.boundary_crossings;
        self.canonical_abi_ops += other.canonical_abi_ops;
        self.indirect_calls += other.indirect_calls;
        self.compile_cost += other.compile_cost;
        self
    }
}

/// Static per-op weight table used until Phase 11 PGO lands.
#[derive(Debug, Clone, Copy)]
pub struct StaticCostModel;

impl StaticCostModel {
    pub fn cost_of_canonical_boundary(&self) -> CostVector {
        CostVector {
            latency: 80,
            boundary_crossings: 1,
            canonical_abi_ops: 1,
            ..CostVector::zero()
        }
    }

    pub fn cost_of_allocation(&self) -> CostVector {
        CostVector {
            latency: 50,
            allocations: 1,
            ..CostVector::zero()
        }
    }
}
