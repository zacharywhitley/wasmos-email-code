//! §9 Model Sources — engine-agnostic representation of where
//! a model's bytes live.
//!
//! Spec §9 body:
//!
//! ```text
//! enum ModelSource {
//!     Bytes { format: ModelFormat, data: Bytes },
//!     Files { format: ModelFormat, files: Vec<ModelFile> },
//!     Artifact(ModelArtifact),
//! }
//! ```
//!
//! OpenVINO IR ships as a `model.xml` + `model.bin` pair; every
//! other supported format is a single opaque byte-buffer. The
//! `Files` variant covers the paired case without leaking the
//! two-file detail to callers — a `resolve_paired_ir()` helper
//! turns any `Files { format: OpenvinoIr, ... }` into the tuple
//! `(xml_bytes, bin_bytes)` the plugin's
//! `ov_core_read_model_from_memory_buffer` call needs.

use crate::security::ArtifactFormat;

/// Well-known model formats the OpenVINO adapter accepts, plus
/// a `Custom` escape for future OpenVINO frontends. Mirrors the
/// `ArtifactFormat` sniffer + adds explicit format tagging
/// (callers pass the format alongside bytes when known, rather
/// than relying on sniffing).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelFormat {
    /// OpenVINO IR — traditionally a `model.xml` + `model.bin`
    /// pair, per §9.
    OpenvinoIr,
    /// ONNX protobuf.
    Onnx,
    /// Any other format the plugin's frontend chain accepts.
    /// The string is the format's short-name identifier (e.g.
    /// `"pdmodel"`, `"tf"`, `"paddle"`).
    Custom(String),
}

impl ModelFormat {
    /// Canonical short-name identifier for this format.
    pub fn as_str(&self) -> &str {
        match self {
            Self::OpenvinoIr => "openvino-ir",
            Self::Onnx => "onnx",
            Self::Custom(s) => s.as_str(),
        }
    }

    /// True if this format is the paired-file OpenVINO IR shape.
    pub fn is_paired(&self) -> bool {
        matches!(self, Self::OpenvinoIr)
    }

    /// Map a sniffed [`ArtifactFormat`] into a concrete
    /// [`ModelFormat`]. Returns `None` for
    /// [`ArtifactFormat::Unknown`] — the caller then has to
    /// declare the format explicitly.
    pub fn from_sniffed(sniffed: ArtifactFormat) -> Option<Self> {
        match sniffed {
            ArtifactFormat::Onnx => Some(Self::Onnx),
            ArtifactFormat::OpenvinoIr => Some(Self::OpenvinoIr),
            ArtifactFormat::Unknown => None,
        }
    }
}

/// One file inside a paired-file model source. §9 example
/// bundles `model.xml` + `model.bin` — the two together form
/// one logical OpenVINO IR model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelFile {
    /// Filename or logical role name (`"model.xml"` /
    /// `"model.bin"`).
    pub name: String,
    /// The file's bytes.
    pub data: Vec<u8>,
}

/// §9 engine-agnostic model source.  Callers hand this to the
/// adapter's `load()` path; the adapter picks the right plugin
/// entry point (raw bytes → `read_model_from_memory_buffer`,
/// paired IR → `read_model_from_memory_buffer` with an
/// explicit weights buffer, artifact → resolve via
/// `cognition_id::ResourceId` then dispatch).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelSource {
    /// Single-buffer format (ONNX). The caller supplies the
    /// full bytes; `format` says how the plugin should parse.
    Bytes {
        format: ModelFormat,
        data: Vec<u8>,
    },
    /// Multi-file format (IR). The caller supplies each named
    /// file in a `Vec<ModelFile>` — for OpenVINO IR the two
    /// entries are `model.xml` + `model.bin`.
    Files {
        format: ModelFormat,
        files: Vec<ModelFile>,
    },
    /// TRI reference — the adapter's caller-supplied resolver
    /// turns this into `Bytes` or `Files` at load time.
    /// `tri` matches `cognition_id::ResourceId`'s parse shape.
    Artifact { tri: String },
}

impl ModelSource {
    /// Returns the declared format when known — `Some` for
    /// `Bytes` and `Files`, `None` for `Artifact` (the resolver
    /// determines format at load).
    pub fn declared_format(&self) -> Option<&ModelFormat> {
        match self {
            Self::Bytes { format, .. } => Some(format),
            Self::Files { format, .. } => Some(format),
            Self::Artifact { .. } => None,
        }
    }

    /// Number of bytes in this source. For `Files` the sum of
    /// every file's byte count. `Artifact` returns `None` (size
    /// unknown until resolved).
    pub fn size_bytes(&self) -> Option<u64> {
        match self {
            Self::Bytes { data, .. } => Some(data.len() as u64),
            Self::Files { files, .. } => {
                Some(files.iter().map(|f| f.data.len() as u64).sum())
            }
            Self::Artifact { .. } => None,
        }
    }

    /// For a paired-file OpenVINO IR source, return
    /// `Ok((xml_bytes, bin_bytes))` — the exact shape
    /// `ov_core_read_model_from_memory_buffer` wants when
    /// weights come from a sidecar. Returns `Err` when:
    ///  * the source is not IR-formatted;
    ///  * the file set is missing either the `.xml` or `.bin`;
    ///  * the source isn't `Files`.
    pub fn resolve_paired_ir(&self) -> Result<(&[u8], &[u8]), PairedIrError> {
        let (format, files) = match self {
            Self::Files { format, files } => (format, files),
            Self::Bytes { .. } => return Err(PairedIrError::NotFiles),
            Self::Artifact { .. } => return Err(PairedIrError::UnresolvedArtifact),
        };
        if !format.is_paired() {
            return Err(PairedIrError::WrongFormat(format.as_str().to_string()));
        }
        let xml = files
            .iter()
            .find(|f| f.name.ends_with(".xml"))
            .ok_or(PairedIrError::MissingXml)?;
        let bin = files
            .iter()
            .find(|f| f.name.ends_with(".bin"))
            .ok_or(PairedIrError::MissingBin)?;
        Ok((&xml.data, &bin.data))
    }
}

/// Failure modes for [`ModelSource::resolve_paired_ir`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PairedIrError {
    /// Source is a single-buffer `Bytes` variant, not `Files`.
    NotFiles,
    /// Source is `Artifact` — the caller must resolve first.
    UnresolvedArtifact,
    /// Format field doesn't declare OpenVINO IR.  Payload is
    /// the format string that was declared.
    WrongFormat(String),
    /// `Files` set has no `.xml` file.
    MissingXml,
    /// `Files` set has no `.bin` file.
    MissingBin,
}

impl std::fmt::Display for PairedIrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFiles => write!(f, "source is not a Files variant"),
            Self::UnresolvedArtifact => write!(f, "artifact must be resolved first"),
            Self::WrongFormat(s) => write!(f, "expected openvino-ir format, got {s}"),
            Self::MissingXml => write!(f, "IR file set has no .xml"),
            Self::MissingBin => write!(f, "IR file set has no .bin"),
        }
    }
}

impl std::error::Error for PairedIrError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_as_str() {
        assert_eq!(ModelFormat::OpenvinoIr.as_str(), "openvino-ir");
        assert_eq!(ModelFormat::Onnx.as_str(), "onnx");
        assert_eq!(ModelFormat::Custom("tf".into()).as_str(), "tf");
    }

    #[test]
    fn is_paired_only_true_for_ir() {
        assert!(ModelFormat::OpenvinoIr.is_paired());
        assert!(!ModelFormat::Onnx.is_paired());
        assert!(!ModelFormat::Custom("tf".into()).is_paired());
    }

    #[test]
    fn from_sniffed_maps_known_formats() {
        assert_eq!(
            ModelFormat::from_sniffed(ArtifactFormat::Onnx),
            Some(ModelFormat::Onnx)
        );
        assert_eq!(
            ModelFormat::from_sniffed(ArtifactFormat::OpenvinoIr),
            Some(ModelFormat::OpenvinoIr)
        );
        assert_eq!(ModelFormat::from_sniffed(ArtifactFormat::Unknown), None);
    }

    #[test]
    fn declared_format_variants() {
        assert!(matches!(
            ModelSource::Bytes {
                format: ModelFormat::Onnx,
                data: vec![]
            }
            .declared_format(),
            Some(ModelFormat::Onnx)
        ));
        assert!(matches!(
            ModelSource::Files {
                format: ModelFormat::OpenvinoIr,
                files: vec![]
            }
            .declared_format(),
            Some(ModelFormat::OpenvinoIr)
        ));
        assert!(ModelSource::Artifact {
            tri: "tg:model/x@sha256:0".into()
        }
        .declared_format()
        .is_none());
    }

    #[test]
    fn size_bytes_sums_files() {
        let src = ModelSource::Files {
            format: ModelFormat::OpenvinoIr,
            files: vec![
                ModelFile {
                    name: "model.xml".into(),
                    data: vec![0; 100],
                },
                ModelFile {
                    name: "model.bin".into(),
                    data: vec![0; 500],
                },
            ],
        };
        assert_eq!(src.size_bytes(), Some(600));
    }

    #[test]
    fn size_bytes_artifact_returns_none() {
        let src = ModelSource::Artifact {
            tri: "tg:model/x@sha256:0".into(),
        };
        assert_eq!(src.size_bytes(), None);
    }

    #[test]
    fn resolve_paired_ir_success() {
        let src = ModelSource::Files {
            format: ModelFormat::OpenvinoIr,
            files: vec![
                ModelFile {
                    name: "model.xml".into(),
                    data: b"<xml/>".to_vec(),
                },
                ModelFile {
                    name: "model.bin".into(),
                    data: b"binbytes".to_vec(),
                },
            ],
        };
        let (xml, bin) = src.resolve_paired_ir().unwrap();
        assert_eq!(xml, b"<xml/>");
        assert_eq!(bin, b"binbytes");
    }

    #[test]
    fn resolve_paired_ir_reversed_order_still_works() {
        // `.bin` first, `.xml` second — resolver shouldn't care.
        let src = ModelSource::Files {
            format: ModelFormat::OpenvinoIr,
            files: vec![
                ModelFile {
                    name: "weights.bin".into(),
                    data: b"bin".to_vec(),
                },
                ModelFile {
                    name: "graph.xml".into(),
                    data: b"xml".to_vec(),
                },
            ],
        };
        let (xml, bin) = src.resolve_paired_ir().unwrap();
        assert_eq!(xml, b"xml");
        assert_eq!(bin, b"bin");
    }

    #[test]
    fn resolve_paired_ir_missing_bin() {
        let src = ModelSource::Files {
            format: ModelFormat::OpenvinoIr,
            files: vec![ModelFile {
                name: "model.xml".into(),
                data: b"<xml/>".to_vec(),
            }],
        };
        assert_eq!(src.resolve_paired_ir(), Err(PairedIrError::MissingBin));
    }

    #[test]
    fn resolve_paired_ir_missing_xml() {
        let src = ModelSource::Files {
            format: ModelFormat::OpenvinoIr,
            files: vec![ModelFile {
                name: "model.bin".into(),
                data: b"bin".to_vec(),
            }],
        };
        assert_eq!(src.resolve_paired_ir(), Err(PairedIrError::MissingXml));
    }

    #[test]
    fn resolve_paired_ir_rejects_non_files() {
        let src = ModelSource::Bytes {
            format: ModelFormat::OpenvinoIr,
            data: vec![],
        };
        assert_eq!(src.resolve_paired_ir(), Err(PairedIrError::NotFiles));
    }

    #[test]
    fn resolve_paired_ir_rejects_artifact() {
        let src = ModelSource::Artifact {
            tri: "tg:model/x@sha256:0".into(),
        };
        assert_eq!(
            src.resolve_paired_ir(),
            Err(PairedIrError::UnresolvedArtifact)
        );
    }

    #[test]
    fn resolve_paired_ir_rejects_wrong_format() {
        let src = ModelSource::Files {
            format: ModelFormat::Onnx,
            files: vec![],
        };
        assert!(matches!(
            src.resolve_paired_ir(),
            Err(PairedIrError::WrongFormat(_))
        ));
    }

    #[test]
    fn paired_ir_error_impls_std_error() {
        let err = PairedIrError::MissingXml;
        let _: &dyn std::error::Error = &err;
        assert_eq!(format!("{err}"), "IR file set has no .xml");
    }
}
