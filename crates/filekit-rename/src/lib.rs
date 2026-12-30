pub mod engine;
pub mod rules;
pub mod undo;

pub use engine::{
    validate_filename, FileOperationRecord, RenameEngine, RenameExecuteResult, RenamePreviewItem,
};
pub use rules::{
    decode_pdf_string, extract_first_meaningful_line, parse_invoice_info_from_text,
    sanitize_filename_component, split_ext, PdfTextExtractor, PdfTitleExtractor, RenameOperation,
    RenameRule,
};
pub use undo::{
    capture_output_identity, ContentIdentity, FileStatIdentity, RenameOutputIdentity,
    RenameUndoStore, UndoFailedItem, UndoOperation, UndoRestoredItem, UndoResult,
    MAX_UNDO_OPERATIONS, MAX_UNDO_TOKENS,
};

#[cfg(test)]
mod tests;
