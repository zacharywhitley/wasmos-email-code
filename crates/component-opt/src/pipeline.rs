//! Optimization pipeline: declared pass sequences keyed by `OptLevel`,
//! plus the driver that runs them, respects `--verify-each`, and
//! produces a `PipelineRunReport`.

use component_ir::Program;

use crate::analysis::AnalysisManager;
use crate::explain::RemarkLog;
use crate::pass::{Pass, PassContext, PassOutcome, PassResult};
use crate::passes::{
    AliasCanonicalize, BindingCanonicalize, DeadComponentElim, DeadPortElim, TrivialAdapterElim,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptLevel {
    O0,
    O1,
    O2,
    O3,
    Oz,
}

impl OptLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            OptLevel::O0 => "-O0",
            OptLevel::O1 => "-O1",
            OptLevel::O2 => "-O2",
            OptLevel::O3 => "-O3",
            OptLevel::Oz => "-Oz",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PipelineOptions {
    pub level: OptLevel,
    pub verify_each: bool,
    pub max_iterations: usize,
}

impl Default for PipelineOptions {
    fn default() -> Self {
        Self {
            level: OptLevel::O2,
            verify_each: false,
            max_iterations: 8,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PipelineRunReport {
    pub iterations: usize,
    pub applied_pass_count: usize,
    pub remarks: RemarkLog,
}

pub struct Pipeline {
    passes: Vec<Box<dyn Pass>>,
    options: PipelineOptions,
}

impl Pipeline {
    pub fn for_level(level: OptLevel) -> Self {
        let passes = Self::default_passes_for(level);
        Self {
            passes,
            options: PipelineOptions {
                level,
                ..PipelineOptions::default()
            },
        }
    }

    pub fn with_options(mut self, options: PipelineOptions) -> Self {
        self.options = options;
        self
    }

    /// Iterate the registered passes in order. Each tuple is
    /// `(name, doc)` as declared on the `Pass` trait.
    pub fn pass_descriptions(&self) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
        self.passes.iter().map(|p| (p.name(), p.doc()))
    }

    pub fn run(&self, program: &mut Program) -> Result<PipelineRunReport, PipelineError> {
        let mut remarks = RemarkLog::new();
        let mut analyses = AnalysisManager::new();
        let mut iterations = 0usize;
        let mut applied = 0usize;
        for iter in 0..self.options.max_iterations {
            iterations = iter + 1;
            let mut any_change = false;
            for p in &self.passes {
                let mut ctx = PassContext {
                    analyses: &mut analyses,
                    remarks: &mut remarks,
                };
                match p
                    .run(program, &mut ctx)
                    .map_err(|e| PipelineError::Pass(e))?
                {
                    PassOutcome::Changed => {
                        applied += 1;
                        any_change = true;
                        if self.options.verify_each {
                            if let Err(errors) = component_ir::verify(program) {
                                return Err(PipelineError::VerifyFailed {
                                    pass: p.name(),
                                    errors,
                                });
                            }
                        }
                    }
                    PassOutcome::NoChange => {}
                }
            }
            if !any_change {
                break;
            }
        }
        Ok(PipelineRunReport {
            iterations,
            applied_pass_count: applied,
            remarks,
        })
    }

    fn default_passes_for(level: OptLevel) -> Vec<Box<dyn Pass>> {
        match level {
            OptLevel::O0 => Vec::new(),
            OptLevel::O1 => vec![
                Box::new(AliasCanonicalize),
                Box::new(BindingCanonicalize),
            ],
            OptLevel::O2 | OptLevel::Oz => vec![
                Box::new(AliasCanonicalize),
                Box::new(BindingCanonicalize),
                Box::new(DeadPortElim),
                Box::new(DeadComponentElim),
                Box::new(TrivialAdapterElim),
            ],
            OptLevel::O3 => vec![
                Box::new(AliasCanonicalize),
                Box::new(BindingCanonicalize),
                Box::new(DeadPortElim),
                Box::new(DeadComponentElim),
                Box::new(TrivialAdapterElim),
                // Phase 5 canonical-ABI optimizer passes.
                Box::new(crate::canonical::LiftLowerRoundTripElim),
                Box::new(crate::canonical::ScalarForwarding),
                Box::new(crate::canonical::AdapterFusion),
                // Phase 12–14 zero-copy passes.
                Box::new(crate::zc::AggregateScalarReplacement),
                Box::new(crate::zc::HostResourcePropagation),
                Box::new(crate::zc::TransitiveRepresentationFlow),
            ],
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error("pass error: {0}")]
    Pass(PassResult),
    #[error("verifier rejected program after pass `{pass}`: {errors:?}")]
    VerifyFailed {
        pass: &'static str,
        errors: Vec<component_ir::VerifyError>,
    },
}
