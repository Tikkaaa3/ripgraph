use std::sync::OnceLock;

use tree_sitter::Language as TsLanguage;

use crate::model::Language;

pub(crate) const KF_LITERAL: u16 = 1 << 0;
pub(crate) const KF_IMPORT: u16 = 1 << 1;
pub(crate) const KF_LOCAL_BIND: u16 = 1 << 2;
pub(crate) const KF_FIELD_TYPE: u16 = 1 << 3;
pub(crate) const KF_CALL: u16 = 1 << 4;
pub(crate) const KF_TYPE_REF: u16 = 1 << 5;
pub(crate) const KF_LANG_EXTRA: u16 = 1 << 6;
pub(crate) const KF_CONTEXT: u16 = 1 << 7;
pub(crate) const KF_SYMBOL: u16 = 1 << 8;
pub(crate) const KF_TS_IDENT: u16 = 1 << 9;
pub(crate) const KF_TS_TYPE_IDENT: u16 = 1 << 10;

/// Precomputed per-grammar field IDs, hot node-kind IDs, and dense `kind_id -> flags` dispatch table.
/// Initialized once per process via `OnceLock` (zero `unsafe`).
pub(crate) struct LangTables {
    // All 35 field names used across `src/parser.rs` (`0` = absent in this grammar).
    pub(crate) f_alias: u16,
    pub(crate) f_alternative: u16,
    pub(crate) f_argument: u16,
    pub(crate) f_arguments: u16,
    pub(crate) f_attribute: u16,
    pub(crate) f_body: u16,
    pub(crate) f_condition: u16,
    pub(crate) f_consequence: u16,
    pub(crate) f_constraint: u16,
    pub(crate) f_constructed_type: u16,
    pub(crate) f_constructor: u16,
    pub(crate) f_declaration: u16,
    pub(crate) f_declaration_kind: u16,
    pub(crate) f_declarator: u16,
    pub(crate) f_expr: u16,
    pub(crate) f_expression: u16,
    pub(crate) f_field: u16,
    pub(crate) f_function: u16,
    pub(crate) f_if_nil: u16,
    pub(crate) f_inherits_from: u16,
    pub(crate) f_interfaces: u16,
    pub(crate) f_key: u16,
    pub(crate) f_left: u16,
    pub(crate) f_macro: u16,
    pub(crate) f_method: u16,
    pub(crate) f_module_name: u16,
    pub(crate) f_name: u16,
    pub(crate) f_object: u16,
    pub(crate) f_operand: u16,
    pub(crate) f_operator: u16,
    pub(crate) f_parameter: u16,
    pub(crate) f_parameters: u16,
    pub(crate) f_path: u16,
    pub(crate) f_pattern: u16,
    pub(crate) f_property: u16,
    pub(crate) f_receiver: u16,
    pub(crate) f_return_type: u16,
    pub(crate) f_right: u16,
    pub(crate) f_scope: u16,
    pub(crate) f_source: u16,
    pub(crate) f_subscript: u16,
    pub(crate) f_suffix: u16,
    pub(crate) f_superclass: u16,
    pub(crate) f_superclasses: u16,
    pub(crate) f_target: u16,
    pub(crate) f_type: u16,
    pub(crate) f_value: u16,

    // Hot node-kind IDs (`u16::MAX` = absent).
    pub(crate) k_attribute_item: u16,
    pub(crate) k_line_comment: u16,
    pub(crate) k_block_comment: u16,
    pub(crate) k_comment: u16,
    pub(crate) k_decorator: u16,
    pub(crate) k_export_statement: u16,
    pub(crate) k_method_definition: u16,
    pub(crate) k_function_signature: u16,
    pub(crate) k_identifier: u16,
    pub(crate) k_object: u16,
    pub(crate) k_token_tree: u16,

    // Dense tables indexed by `node.kind_id() as usize`.
    kind_flags: Vec<u16>,
    kind_names: Vec<String>,
}

impl LangTables {
    #[inline]
    pub(crate) fn kind_flags(&self, kind_id: u16) -> u16 {
        self.kind_flags
            .get(kind_id as usize)
            .copied()
            .unwrap_or(0)
    }

    #[inline]
    pub(crate) fn kind_name(&'static self, kind_id: u16) -> &'static str {
        self.kind_names
            .get(kind_id as usize)
            .map(|s| s.as_str())
            .unwrap_or("")
    }

    pub(crate) fn for_language(language: Language, ts_lang: &TsLanguage) -> &'static Self {
        static RUST: OnceLock<LangTables> = OnceLock::new();
        static TS: OnceLock<LangTables> = OnceLock::new();
        static TSX: OnceLock<LangTables> = OnceLock::new();
        static JS: OnceLock<LangTables> = OnceLock::new();
        static PY: OnceLock<LangTables> = OnceLock::new();
        static GO: OnceLock<LangTables> = OnceLock::new();
        static CSHARP: OnceLock<LangTables> = OnceLock::new();
        static JAVA: OnceLock<LangTables> = OnceLock::new();
        static C: OnceLock<LangTables> = OnceLock::new();
        static CPP: OnceLock<LangTables> = OnceLock::new();
        static RUBY: OnceLock<LangTables> = OnceLock::new();
        static PHP: OnceLock<LangTables> = OnceLock::new();
        static KOTLIN: OnceLock<LangTables> = OnceLock::new();
        static SWIFT: OnceLock<LangTables> = OnceLock::new();
        static OTHER: OnceLock<LangTables> = OnceLock::new();

        let slot = match language {
            Language::Rust => &RUST,
            Language::TypeScript => &TS,
            Language::Tsx => &TSX,
            Language::JavaScript => &JS,
            Language::Python => &PY,
            Language::Go => &GO,
            Language::CSharp => &CSHARP,
            Language::Java => &JAVA,
            Language::C => &C,
            Language::Cpp => &CPP,
            Language::Ruby => &RUBY,
            Language::Php => &PHP,
            Language::Kotlin => &KOTLIN,
            Language::Swift => &SWIFT,
            _ => &OTHER,
        };
        slot.get_or_init(|| Self::build(language, ts_lang))
    }

    fn build(language: Language, ts_lang: &TsLanguage) -> Self {
        let fid = |name: &str| -> u16 {
            ts_lang
                .field_id_for_name(name)
                .map(|id| id.get())
                .unwrap_or(0)
        };
        let kid = |name: &str| -> u16 {
            let id = ts_lang.id_for_node_kind(name, true);
            if id == 0 {
                u16::MAX
            } else {
                id
            }
        };

        let count = ts_lang.node_kind_count();
        let mut kind_flags = vec![0u16; count];
        let mut kind_names = vec![String::new(); count];
        for id in 0..count {
            let Some(k) = ts_lang.node_kind_for_id(id as u16) else {
                continue;
            };
            kind_names[id] = k.to_string();
            if !ts_lang.node_kind_is_named(id as u16) {
                continue;
            }
            kind_flags[id] = compute_kind_flags(language, k);
        }

        Self {
            f_alias: fid("alias"),
            f_alternative: fid("alternative"),
            f_argument: fid("argument"),
            f_arguments: fid("arguments"),
            f_attribute: fid("attribute"),
            f_body: fid("body"),
            f_condition: fid("condition"),
            f_consequence: fid("consequence"),
            f_constraint: fid("constraint"),
            f_constructed_type: fid("constructed_type"),
            f_constructor: fid("constructor"),
            f_declaration: fid("declaration"),
            f_declaration_kind: fid("declaration_kind"),
            f_declarator: fid("declarator"),
            f_expr: fid("expr"),
            f_expression: fid("expression"),
            f_field: fid("field"),
            f_function: fid("function"),
            f_if_nil: fid("if_nil"),
            f_inherits_from: fid("inherits_from"),
            f_interfaces: fid("interfaces"),
            f_key: fid("key"),
            f_left: fid("left"),
            f_macro: fid("macro"),
            f_method: fid("method"),
            f_module_name: fid("module_name"),
            f_name: fid("name"),
            f_object: fid("object"),
            f_operand: fid("operand"),
            f_operator: fid("operator"),
            f_parameter: fid("parameter"),
            f_parameters: fid("parameters"),
            f_path: fid("path"),
            f_pattern: fid("pattern"),
            f_property: fid("property"),
            f_receiver: fid("receiver"),
            f_return_type: fid("return_type"),
            f_right: fid("right"),
            f_scope: fid("scope"),
            f_source: fid("source"),
            f_subscript: fid("subscript"),
            f_suffix: fid("suffix"),
            f_superclass: fid("superclass"),
            f_superclasses: fid("superclasses"),
            f_target: fid("target"),
            f_type: fid("type"),
            f_value: fid("value"),

            k_attribute_item: kid("attribute_item"),
            k_line_comment: kid("line_comment"),
            k_block_comment: kid("block_comment"),
            k_comment: kid("comment"),
            k_decorator: kid("decorator"),
            k_export_statement: kid("export_statement"),
            k_method_definition: kid("method_definition"),
            k_function_signature: kid("function_signature"),
            k_identifier: kid("identifier"),
            k_object: kid("object"),
            k_token_tree: kid("token_tree"),

            kind_flags,
            kind_names,
        }
    }
}

fn compute_kind_flags(language: Language, kind: &str) -> u16 {
    let mut f = 0u16;

    // 1. Literals (all languages)
    if matches!(
        kind,
        "string" | "string_literal" | "string_fragment" | "interpreted_string_literal"
    ) {
        f |= KF_LITERAL;
    }

    // 2. Imports
    let is_import = match (language, kind) {
        (
            Language::TypeScript | Language::Tsx,
            "import_statement" | "export_statement" | "variable_declarator",
        ) => true,
        (
            Language::JavaScript,
            "import_statement"
                | "export_statement"
                | "variable_declarator"
                | "assignment_expression"
                | "call_expression",
        ) => true,
        (
            Language::Python,
            "import_statement" | "import_from_statement" | "assignment",
        ) => true,
        (Language::Rust, "use_declaration" | "mod_item") => true,
        (Language::Go, "import_spec" | "package_clause") => true,
        (Language::CSharp, "using_directive" | "namespace_declaration" | "file_scoped_namespace_declaration") => true,
        (Language::Java, "import_declaration") => true,
        (Language::C | Language::Cpp, "preproc_include") => true,
        (Language::Ruby, "call") => true,
        (Language::Php, "namespace_use_declaration" | "namespace_definition") => true,
        (Language::Kotlin, "package_header" | "import") => true,
        (Language::Swift, "import_declaration") => true,
        _ => false,
    };
    if is_import {
        f |= KF_IMPORT;
    }

    // 3a. Local bindings (including wildcard parameter arm)
    let is_local_bind = matches!(
        kind,
        "parameter" | "typed_parameter" | "typed_default_parameter"
    ) || match (language, kind) {
        (
            Language::TypeScript | Language::Tsx,
            "type_parameter"
            | "variable_declarator"
            | "function_declaration"
            | "generator_function_declaration"
            | "assignment_expression"
            | "required_parameter"
            | "optional_parameter"
            | "catch_clause"
            | "for_in_statement"
            | "arrow_function"
            | "return_statement",
        ) => true,
        (
            Language::JavaScript,
            "variable_declarator"
            | "function_declaration"
            | "generator_function_declaration"
            | "assignment_expression"
            | "required_parameter"
            | "optional_parameter"
            | "formal_parameters"
            | "catch_clause"
            | "for_in_statement"
            | "arrow_function"
            | "return_statement",
        ) => true,
        (
            Language::Python,
            "default_parameter" | "typed_default_parameter" | "as_pattern" | "assignment" | "return_statement",
        ) => true,
        (
            Language::Rust,
            "let_declaration" | "let_condition" | "for_expression" | "match_pattern" | "closure_parameters",
        ) => true,
        (
            Language::Go,
            "parameter_declaration"
                | "variadic_parameter_declaration"
                | "const_spec"
                | "var_spec"
                | "short_var_declaration"
                | "range_clause"
                | "receive_statement"
                | "type_switch_statement"
                | "type_case",
        ) => true,
        (
            Language::Java,
            "local_variable_declaration"
                | "formal_parameter"
                | "spread_parameter"
                | "resource"
                | "class_body"
                | "interface_body"
                | "enum_body_declarations"
                | "type_parameters"
                | "enhanced_for_statement"
                | "catch_formal_parameter"
                | "lambda_expression"
                | "instanceof_expression",
        ) => true,
        (
            Language::CSharp,
            "variable_declaration"
                | "parameter"
                | "foreach_statement"
                | "declaration_pattern"
                | "recursive_pattern"
                | "declaration_expression"
                | "catch_declaration",
        ) => true,
        (
            Language::C | Language::Cpp,
            "declaration" | "parameter_declaration",
        ) => true,
        (Language::Cpp, "alias_declaration" | "type_definition" | "namespace_alias_definition" | "optional_parameter_declaration" | "for_range_loop" | "function_definition" | "template_declaration") => true,
        (
            Language::Php,
            "simple_parameter" | "property_promotion_parameter" | "assignment_expression",
        ) => true,
        (
            Language::Ruby,
            "assignment" | "method" | "method_parameters" | "block_parameters" | "lambda_parameters" | "rescue",
        ) => true,
        (
            Language::Kotlin,
            "property_declaration" | "parameter" | "class_parameter" | "lambda_parameters" | "for_statement" | "catch_block" | "when_entry" | "is_expression",
        ) => true,
        (Language::Swift, "property_declaration" | "parameter" | "pattern" | "typealias_declaration" | "if_statement" | "guard_statement" | "while_statement" | "lambda_parameter") => true,
        _ => false,
    };
    if is_local_bind {
        f |= KF_LOCAL_BIND;
    }

    // 3b. Field types
    let is_field_type = matches!(
        (language, kind),
        (Language::Rust | Language::Go | Language::C | Language::Cpp, "field_declaration")
            | (Language::Rust, "type_item")
            | (
                Language::TypeScript | Language::Tsx | Language::JavaScript,
                "public_field_definition"
                    | "property_signature"
                    | "assignment_expression"
                    | "required_parameter"
                    | "optional_parameter"
            )
            | (
                Language::Java,
                "field_declaration" | "constant_declaration" | "enum_constant" | "record_declaration" | "type_parameters"
            )
            | (
                Language::CSharp,
                "field_declaration"
                    | "property_declaration"
                    | "record_declaration"
                    | "class_declaration"
                    | "struct_declaration"
                    | "interface_declaration"
                    | "method_declaration"
            )
            | (
                Language::Php,
                "property_declaration" | "property_promotion_parameter"
            )
            | (
                Language::Kotlin,
                "property_declaration" | "class_parameter" | "enum_entry"
            )
            | (Language::Swift, "property_declaration" | "protocol_property_declaration" | "enum_entry")
            | (Language::Python, "assignment")
    );
    if is_field_type {
        f |= KF_FIELD_TYPE;
    }

    // 4a. Calls
    let is_call = matches!(
        (language, kind),
        (
            Language::Rust
                | Language::TypeScript
                | Language::Tsx
                | Language::JavaScript
                | Language::Go
                | Language::C
                | Language::Cpp,
            "call_expression"
        ) | (
            Language::Cpp,
            "new_expression" | "field_initializer" | "init_declarator" | "compound_literal_expression" | "function_declarator"
                | "binary_expression" | "assignment_expression" | "subscript_expression" | "unary_expression" | "update_expression"
        )
            | (Language::Go, "type_conversion_expression")
            | (Language::Python, "call")
            | (Language::Ruby, "call" | "identifier" | "super")
            | (
                Language::Php,
                "function_call_expression"
                    | "member_call_expression"
                    | "nullsafe_member_call_expression"
                    | "scoped_call_expression"
                    | "object_creation_expression"
            )
            | (
                Language::CSharp,
                "invocation_expression"
                    | "object_creation_expression"
                    | "implicit_object_creation_expression"
                    | "constructor_initializer"
                    | "attribute"
            )
            | (
                Language::Java,
                "method_invocation"
                    | "object_creation_expression"
                    | "enum_constant"
                    | "explicit_constructor_invocation"
                    | "method_reference"
            )
            | (
                Language::Kotlin,
                "call_expression"
                    | "callable_reference"
                    | "enum_entry"
                    | "constructor_delegation_call"
                    | "constructor_invocation"
                    | "infix_expression"
            )
            | (
                Language::Swift,
                "call_expression" | "constructor_expression" | "attribute"
            )
    );
    if is_call {
        f |= KF_CALL;
    }

    // 4b. Type references
    let is_type_ref = match (language, kind) {
        (
            Language::Rust,
            "struct_expression"
            | "tuple_struct_pattern"
            | "struct_pattern"
            | "scoped_identifier"
            | "type_identifier",
        ) => true,
        (
            Language::TypeScript | Language::Tsx | Language::JavaScript,
            "type_identifier" | "new_expression",
        ) => true,
        (Language::Python, "type" | "except_clause" | "raise_statement") => true,
        (Language::Go, "type_identifier" | "type_spec" | "type_alias") => true,
        _ => false,
    };
    if is_type_ref {
        f |= KF_TYPE_REF;
    }

    // 4c. Per-language extra walk_node work
    let is_lang_extra = match (language, kind) {
        (Language::Rust, "macro_invocation") => true,
        (Language::C | Language::Cpp, "preproc_def" | "preproc_function_def") => true,
        (
            Language::TypeScript | Language::Tsx | Language::JavaScript,
            "jsx_opening_element"
            | "jsx_self_closing_element"
            | "member_expression"
            | "variable_declarator"
            | "call_expression"
            | "arrow_function"
            | "new_expression"
            | "pair"
            | "object"
            | "array"
            | "decorator"
            | "jsx_attribute"
            | "assignment_expression"
            | "return_statement"
            | "public_field_definition"
            | "field_definition"
            | "type_alias_declaration",
        ) => true,
        (
            Language::Python,
            "attribute"
            | "decorator"
            | "call"
            | "return_statement"
            | "yield"
            | "assignment"
            | "pair"
            | "list"
            | "tuple"
            | "set"
            | "default_parameter"
            | "typed_default_parameter"
            | "comparison_operator",
        ) => true,
        _ => false,
    };
    if is_lang_extra {
        f |= KF_LANG_EXTRA;
    }

    // 5. Context / scope-depth tracking
    let is_context = match (language, kind) {
        (Language::Rust, "mod_item" | "impl_item") => true,
        (Language::Python, "if_statement") => true,
        (Language::JavaScript, "ambient_declaration") => true,
        (Language::Java, "object_creation_expression" | "enum_constant") => true,
        (
            Language::TypeScript | Language::Tsx,
            "ambient_declaration"
            | "import_statement"
            | "type_annotation"
            | "type_arguments"
            | "type_parameters"
            | "implements_clause"
            | "extends_type_clause"
            | "interface_declaration"
            | "type_alias_declaration"
            | "export_statement"
            | "class_declaration"
            | "abstract_class_declaration",
        ) => true,
        _ => false,
    };
    if is_context {
        f |= KF_CONTEXT;
    }

    if matches!(language, Language::TypeScript | Language::Tsx) {
        if matches!(kind, "identifier" | "shorthand_property_identifier") {
            f |= KF_TS_IDENT;
        } else if kind == "type_identifier" {
            f |= KF_TS_TYPE_IDENT;
        }
    }

    // 6. Symbols & walk_node symbol-fallback scopes
    let is_symbol = match (language, kind) {
        (
            Language::Rust,
            "function_item"
            | "function_signature_item"
            | "struct_item"
            | "enum_item"
            | "trait_item"
            | "type_item"
            | "const_item"
            | "static_item"
            | "macro_definition"
            | "impl_item",
        ) => true,
        (
            Language::TypeScript | Language::Tsx | Language::JavaScript,
            "function_declaration"
            | "generator_function_declaration"
            | "method_definition"
            | "abstract_method_signature"
            | "method_signature"
            | "property_signature"
            | "public_field_definition"
            | "field_definition"
            | "class_declaration"
            | "abstract_class_declaration"
            | "interface_declaration"
            | "type_alias_declaration"
            | "enum_declaration"
            | "variable_declarator"
            | "pair"
            | "assignment_expression"
            | "call_expression",
        ) => true,
        (
            Language::Python,
            "function_definition" | "class_definition" | "assignment",
        ) => true,
        (
            Language::Go,
            "function_declaration"
            | "method_declaration"
            | "method_elem"
            | "type_spec"
            | "type_alias"
            | "const_spec"
            | "var_spec",
        ) => true,
        (
            Language::Java,
            "class_declaration"
            | "record_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "annotation_type_declaration"
            | "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "field_declaration"
            | "constant_declaration"
            | "enum_constant"
            | "annotation_type_element_declaration",
        ) => true,
        (
            Language::CSharp,
            "class_declaration"
            | "record_declaration"
            | "struct_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "method_declaration"
            | "constructor_declaration"
            | "field_declaration"
            | "property_declaration"
            | "event_declaration"
            | "event_field_declaration"
            | "delegate_declaration"
            | "enum_member_declaration"
            | "indexer_declaration"
            | "operator_declaration"
            | "conversion_operator_declaration"
            | "local_function_statement",
        ) => true,
        (
            Language::Cpp,
            "field_declaration",
        ) => true,
        (
            Language::C | Language::Cpp,
            "function_definition"
            | "struct_specifier"
            | "class_specifier"
            | "enum_specifier"
            | "namespace_definition",
        ) => true,
        (
            Language::Ruby,
            "class" | "module" | "method" | "singleton_method" | "call" | "assignment" | "alias",
        ) => true,
        (
            Language::Php,
            "class_declaration"
            | "interface_declaration"
            | "trait_declaration"
            | "enum_declaration"
            | "function_definition"
            | "method_declaration"
            | "property_declaration"
            | "property_promotion_parameter"
            | "const_declaration"
            | "enum_case",
        ) => true,
        (
            Language::Kotlin,
            "class_declaration"
            | "object_declaration"
            | "function_declaration"
            | "secondary_constructor"
            | "property_declaration"
            | "enum_entry"
            | "type_alias",
        ) => true,
        (
            Language::Swift,
            "class_declaration"
            | "protocol_declaration"
            | "function_declaration"
            | "protocol_function_declaration"
            | "init_declaration"
            | "deinit_declaration"
            | "subscript_declaration"
            | "property_declaration"
            | "protocol_property_declaration"
            | "enum_entry"
            | "typealias_declaration"
            | "associatedtype_declaration",
        ) => true,
        _ => false,
    };
    if is_symbol {
        f |= KF_SYMBOL;
    }

    f
}
