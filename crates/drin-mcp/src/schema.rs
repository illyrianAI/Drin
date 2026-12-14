//! MCP tool JSON Schema definitions for `drin-mcp`.

use serde_json::{json, Value};

pub fn definitions() -> Value {
    json!([
        {
            "name": "drin_list_formats",
            "description": "List all supported Drin formats, file extensions, capabilities, and size limits.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "drin_validate",
            "description": "Validate JSON, CSV, TSV, TOML, YAML, HTML, INI, JSONC, NDJSON, or Markdown syntax using Drin's parser.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Inline text to validate (provide text or path)." },
                    "path": { "type": "string", "description": "File path inside --root to validate." },
                    "format": { "type": "string", "description": "Optional format id (json, csv, toml, yaml, html, markdown, ini, jsonc, ndjson, tsv, plain)." }
                }
            }
        },
        {
            "name": "drin_format",
            "description": "Format, minify, or sort JSON keys using Drin's streaming formatters (read-only: returns transformed text).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Inline text to transform (provide text or path)." },
                    "path": { "type": "string", "description": "File path inside --root to read and transform." },
                    "format": { "type": "string", "description": "Optional format id (auto-detected if omitted)." },
                    "mode": { "type": "string", "enum": ["format", "minify", "sort_keys"], "description": "Transformation mode (default: format)." }
                }
            }
        },
        {
            "name": "drin_doc_stats",
            "description": "Compute zero-copy byte, char, line, and word counts, encoding, and line endings using Drin's rope buffer.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string" },
                    "path": { "type": "string" }
                }
            }
        },
        {
            "name": "drin_read_file",
            "description": "Safely read a regular text file (confined to --root, bounded, decoded) with optional 1-based line range (max 500 lines).",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "start_line": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 }
                }
            }
        },
        {
            "name": "drin_search_folder",
            "description": "Multi-CPU folder search using Drin's regex-cursor search engine (confined to --root).",
            "inputSchema": {
                "type": "object",
                "required": ["pattern"],
                "properties": {
                    "pattern": { "type": "string" },
                    "subpath": { "type": "string", "description": "Directory relative to --root (default: .)." },
                    "use_regex": { "type": "boolean" },
                    "case_sensitive": { "type": "boolean" },
                    "whole_word": { "type": "boolean" },
                    "include_hidden": { "type": "boolean" },
                    "extensions": { "type": "array", "items": { "type": "string" } },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 500 }
                }
            }
        },
        {
            "name": "drin_inspect_dpx",
            "description": "Inspect and verify a .dpx WebAssembly extension package inside --root (manifest, trust, permissions, imports).",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": { "path": { "type": "string" } }
            }
        },
        {
            "name": "drin_run_dpx",
            "description": "Run a .dpx extension command, formatter, validator, preview, or provider inside Drin's fuel-metered Wasm sandbox.",
            "inputSchema": {
                "type": "object",
                "required": ["path", "call"],
                "properties": {
                    "path": { "type": "string" },
                    "call": { "type": "string", "enum": ["command", "format", "minify", "validate", "preview", "complete", "spell", "status", "outline"] },
                    "id": { "type": "string" },
                    "input": { "type": "string" },
                    "settings": { "type": "object" }
                }
            }
        }
    ])
}
