use std::{
    collections::BTreeSet,
    ops::Range,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use rustc_hash::FxHashMap;
use syntect::{
    highlighting::{
        HighlightIterator, HighlightState, Highlighter as SyntectHighlighter, Theme as SyntectTheme,
    },
    parsing::{ClearAmount, ParseState, ScopeStack, ScopeStackOp, SyntaxSet},
    util::LinesWithEndings,
};

use super::*;
use crate::{
    config::{
        AutocdStyle, DynamicConfigType, HighlightingConfig, RegexCaptureConfig, RegexCaptureRef,
        RegexConfig,
    },
    highlighting::{
        dynamic::{
            DynamicHighlightingOptions, DynamicScopes, DynamicTokenGroup, DynamicTokenGroupBuilder,
            DynamicType, classify_argument, classify_callable,
        },
        historyexpansion::HistoryExpanded,
        syntax::load_syntax_set,
    },
    theme::{ScopeMapping, Theme, ThemeSource},
};

/// Flattens a list of spans and mixes styles when necessary. The resulting
/// spans are non-overlapping and sorted by start index.
fn flatten_spans(spans: Vec<Span>) -> Vec<Span> {
    if spans.is_empty() {
        return spans;
    }

    let mut events = Vec::with_capacity(spans.len() * 2);
    for (index, span) in spans.iter().enumerate() {
        if span.start < span.end {
            events.push((span.start, index, true));
            events.push((span.end, index, false));
        }
    }
    events.sort_unstable();

    let mut active = BTreeSet::new();
    let mut result: Vec<Span> = Vec::new();
    let mut i = 0;

    while i < events.len() {
        let position = events[i].0;

        while i < events.len() && events[i].0 == position {
            let (_, index, start) = events[i];
            if start {
                active.insert(index);
            } else {
                active.remove(&index);
            }
            i += 1;
        }

        let Some(&(end, _, _)) = events.get(i) else {
            break;
        };

        let style = active.iter().fold(None, |style, &index| {
            Some(match style {
                Some(base) => mix_styles(&base, &spans[index].style),
                None => spans[index].style.clone(),
            })
        });

        if let Some(style) = style {
            if let Some(last) = result.last_mut()
                && last.end == position
                && last.style == style
            {
                last.end = end;
            } else {
                result.push(Span {
                    start: position,
                    end,
                    style,
                });
            }
        }
    }

    result
}

fn mix_spans(base: Vec<Span>, mut mixins: Vec<Span>) -> Vec<Span> {
    // make sure mixins are sorted
    mixins.sort_unstable_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));

    // collect all boundary positions where the active state changes
    let mut positions = Vec::new();
    for s in base.iter().chain(mixins.iter()) {
        positions.push(s.start);
        positions.push(s.end);
    }
    positions.sort_unstable();
    positions.dedup();

    let mut result = Vec::new();
    let mut bi = 0;
    let mut mi = 0;

    for w in positions.windows(2) {
        let (lo, hi) = (w[0], w[1]);

        // advance past spans that end at or before lo
        while bi < base.len() && base[bi].end <= lo {
            bi += 1;
        }
        while mi < mixins.len() && mixins[mi].end <= lo {
            mi += 1;
        }

        let active_base = base.get(bi).filter(|s| s.start <= lo && hi <= s.end);
        let active_mixin = mixins.get(mi).filter(|s| s.start <= lo && hi <= s.end);

        let style = match (active_base, active_mixin) {
            (Some(b), Some(m)) => Some(mix_styles(&b.style, &m.style)),
            (Some(b), None) => Some(b.style.clone()),
            (None, Some(m)) => Some(m.style.clone()),
            (None, None) => None,
        };

        if let Some(style) = style {
            // merge with previous span if styles match
            if let Some(last) = result.last_mut() {
                let last: &mut Span = last;
                if last.end == lo && last.style == style {
                    last.end = hi;
                    continue;
                }
            }
            result.push(Span {
                start: lo,
                end: hi,
                style,
            });
        }
    }

    result
}

fn mix_static_styles(base: &StaticStyle, mixin: &StaticStyle) -> StaticStyle {
    StaticStyle {
        foreground_color: mixin
            .foreground_color
            .clone()
            .or_else(|| base.foreground_color.clone()),
        background_color: mixin
            .background_color
            .clone()
            .or_else(|| base.background_color.clone()),
        bold: mixin.bold.or(base.bold),
        underline: mixin.underline.or(base.underline),
    }
}

fn mix_styles(base: &SpanStyle, mixin: &SpanStyle) -> SpanStyle {
    match (base, mixin) {
        (SpanStyle::Static(base), SpanStyle::Static(mixin)) => {
            SpanStyle::Static(mix_static_styles(base, mixin))
        }

        (
            SpanStyle::Static(base_style),
            SpanStyle::Dynamic(DynamicStyle::Nameddir {
                name,
                parsed_path,
                dynamic_type,
                ..
            }),
        ) => SpanStyle::Dynamic(DynamicStyle::Nameddir {
            name: name.clone(),
            parsed_path: parsed_path.clone(),
            dynamic_type: *dynamic_type,
            base_style: Some(base_style.clone()),
        }),

        (
            SpanStyle::Static(base_style),
            SpanStyle::Dynamic(DynamicStyle::Callable {
                parsed_callable,
                autocd_style: Some(autocd_style),
            }),
        ) => SpanStyle::Dynamic(DynamicStyle::Callable {
            parsed_callable: parsed_callable.clone(),
            autocd_style: Some(mix_static_styles(base_style, autocd_style)),
        }),

        (_, SpanStyle::Dynamic(m)) => SpanStyle::Dynamic(m.clone()),

        // this should actually be unreachable since base should always only
        // contain static span styles
        (SpanStyle::Dynamic(_), SpanStyle::Static(m)) => SpanStyle::Static(m.clone()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CallableType {
    Alias,
    Builtin,
    Command,
    Function,
    Missing,
    Unknown,
}

pub struct HighlighterBuilder<'a> {
    config: &'a HighlightingConfig,
    home_dir: Option<String>,
}

impl<'a> HighlighterBuilder<'a> {
    pub fn new(config: &'a HighlightingConfig) -> Self {
        Self {
            config,
            home_dir: None,
        }
    }

    #[cfg(test)]
    pub fn home_dir(mut self, home_dir: String) -> Self {
        self.home_dir = Some(home_dir);
        self
    }

    pub fn build(self) -> Result<Highlighter> {
        let home_dir = self.home_dir.map(anyhow::Ok).unwrap_or_else(|| {
            let home = dirs::home_dir().context("Unable to find home directory")?;
            Ok(home
                .to_str()
                .context("Unable to convert home directory to string")?
                .to_owned())
        })?;
        Highlighter::new(self.config, home_dir)
    }
}

/// Options for the calling [`Highlighter::highlight`]
pub struct HighlightingRequest<'a, P> {
    cursor: Option<usize>,
    pwd: Option<&'a str>,
    cdpath: Vec<&'a str>,
    galiases: Vec<&'a str>,
    history_expansions_enabled: bool,
    autocd_enabled: bool,
    resolve_nameddirs: bool,
    predicate: P,
}

impl<'a, P> HighlightingRequest<'a, P> {
    /// Set the cursor position in the command (character index)
    pub fn with_cursor(mut self, cursor: usize) -> Self
    where
        P: Copy,
    {
        self.cursor = Some(cursor);
        self
    }

    /// Set the current working directory
    pub fn with_pwd<'b, O>(self, pwd: O) -> HighlightingRequest<'b, P>
    where
        O: Into<Option<&'b str>>,
        P: Copy,
        'a: 'b,
    {
        HighlightingRequest {
            pwd: pwd.into(),
            ..self
        }
    }

    /// Set the newline-separated directories to search for cd-like commands
    pub fn with_cdpath<'b>(self, cdpath: Vec<&'b str>) -> HighlightingRequest<'b, P>
    where
        P: Copy,
        'a: 'b,
    {
        HighlightingRequest { cdpath, ..self }
    }

    /// Set the global alias names defined in the user's shell
    pub fn with_galiases<'b>(self, galiases: Vec<&'b str>) -> HighlightingRequest<'b, P>
    where
        P: Copy,
        'a: 'b,
    {
        HighlightingRequest { galiases, ..self }
    }

    /// Enable or disable highlighting of history expansions
    pub fn with_history_expansions(mut self, enabled: bool) -> Self
    where
        P: Copy,
    {
        self.history_expansions_enabled = enabled;
        self
    }

    /// Enable or disable directory highlighting for AUTO_CD targets in callable
    /// position.
    pub fn with_autocd(mut self, enabled: bool) -> Self
    where
        P: Copy,
    {
        self.autocd_enabled = enabled;
        self
    }

    /// Enable or disable support for named directories resolution
    pub fn with_nameddirs(mut self, enabled: bool) -> Self
    where
        P: Copy,
    {
        self.resolve_nameddirs = enabled;
        self
    }

    /// Set the predicate function that determines which spans should be
    /// highlighted The predicate function takes a character index range and
    /// returns `true` if the span within that range should be highlighted, and
    /// `false` otherwise.
    pub fn with_predicate<Q>(self, predicate: Q) -> HighlightingRequest<'a, Q>
    where
        Q: Fn(&Range<usize>) -> bool,
    {
        HighlightingRequest {
            cursor: self.cursor,
            pwd: self.pwd,
            cdpath: self.cdpath,
            galiases: self.galiases,
            history_expansions_enabled: self.history_expansions_enabled,
            autocd_enabled: self.autocd_enabled,
            resolve_nameddirs: self.resolve_nameddirs,
            predicate,
        }
    }
}

impl Default for HighlightingRequest<'_, fn(&Range<usize>) -> bool> {
    fn default() -> Self {
        Self {
            cursor: None,
            pwd: None,
            cdpath: Vec::new(),
            galiases: Vec::new(),
            history_expansions_enabled: true,
            autocd_enabled: false,
            resolve_nameddirs: false,
            predicate: |_: &Range<usize>| true,
        }
    }
}

pub struct Highlighter {
    home_dir: String,
    max_line_length: usize,
    timeout: Duration,
    dynamic_callables_enabled: bool,
    dynamic_arguments_type: DynamicConfigType,
    autocd_style: AutocdStyle,
    regex: Vec<RegexConfig>,
    syntax_set: SyntaxSet,
    theme: Theme,
    scope_mapping: ScopeMapping,
    syntect_theme: SyntectTheme,
    callable_choices: FxHashMap<CallableType, StaticStyle>,
    dynamic_scopes: DynamicScopes,
}

impl Highlighter {
    pub fn new(config: &HighlightingConfig, home_dir: String) -> Result<Self> {
        let syntax_set = load_syntax_set(&config.precommands);

        let theme = Theme::load(&config.theme)?;
        let scope_mapping = ScopeMapping::new(&theme);
        let syntect_theme =
            theme
                .to_syntect(&scope_mapping)
                .with_context(|| match &config.theme {
                    ThemeSource::CatppuccinFrappe => {
                        "Failed to parse catppuccin-frappe theme".to_string()
                    }
                    ThemeSource::CatppuccinLatte => {
                        "Failed to parse catppuccin-latte theme".to_string()
                    }
                    ThemeSource::CatppuccinMacchiato => {
                        "Failed to parse catppuccin-macchiato theme".to_string()
                    }
                    ThemeSource::CatppuccinMocha => {
                        "Failed to parse catppuccin-mocha theme".to_string()
                    }
                    ThemeSource::Classic => "Failed to parse classic theme".to_string(),
                    ThemeSource::Kanagawa => "Failed to parse kanagawa theme".to_string(),
                    ThemeSource::Lavender => "Failed to parse lavender theme".to_string(),
                    ThemeSource::Nord => "Failed to parse nord theme".to_string(),
                    ThemeSource::Patina => "Failed to parse default theme".to_string(),
                    ThemeSource::Simple => "Failed to parse simple theme".to_string(),
                    ThemeSource::Solarized => "Failed to parse solarized theme".to_string(),
                    ThemeSource::TokyoNight => "Failed to parse tokyonight theme".to_string(),
                    ThemeSource::File(path) => format!("Failed to parse theme file `{path}'"),
                })?;

        let mut callable_choices: FxHashMap<CallableType, StaticStyle> = FxHashMap::default();
        if let Some(alias_style) = resolve_static_style(DYNAMIC_CALLABLE_ALIAS, &theme) {
            callable_choices.insert(CallableType::Alias, alias_style);
        }
        if let Some(builtin_style) = resolve_static_style(DYNAMIC_CALLABLE_BUILTIN, &theme) {
            callable_choices.insert(CallableType::Builtin, builtin_style);
        }
        if let Some(command_style) = resolve_static_style(DYNAMIC_CALLABLE_COMMAND, &theme) {
            callable_choices.insert(CallableType::Command, command_style);
        }
        if let Some(function_style) = resolve_static_style(DYNAMIC_CALLABLE_FUNCTION, &theme) {
            callable_choices.insert(CallableType::Function, function_style);
        }
        if let Some(missing_style) = resolve_static_style(DYNAMIC_CALLABLE_MISSING, &theme) {
            callable_choices.insert(CallableType::Missing, missing_style);
        }
        if let Some(else_style) = resolve_static_style(CALLABLE, &theme) {
            callable_choices.insert(CallableType::Unknown, else_style);
        }

        Ok(Self {
            home_dir,
            max_line_length: config.max_line_length,
            timeout: config.timeout,
            dynamic_callables_enabled: config.dynamic.callables,
            dynamic_arguments_type: config.dynamic.paths,
            autocd_style: config.autocd_style,
            regex: config.regex.clone(),
            syntax_set,
            theme,
            scope_mapping,
            syntect_theme,
            callable_choices,
            dynamic_scopes: DynamicScopes::new(),
        })
    }

    /// Return the theme used for highlighting
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Return a list of dynamic style choices the plugin has for callables
    pub fn callable_choices(&self) -> &FxHashMap<CallableType, StaticStyle> {
        &self.callable_choices
    }

    /// Classify a resolved dynamic path and combine the resulting style with
    /// the static style captured before named-directory resolution.
    pub fn classify_dynamic<P>(
        &self,
        path: String,
        range: &Range<usize>,
        dynamic_type: DynamicType,
        base_style: Option<&StaticStyle>,
        request: &HighlightingRequest<P>,
    ) -> Option<SpanStyle> {
        let options = self.dynamic_options(request)?;

        let style = match dynamic_type {
            DynamicType::Callable => classify_callable(path, range, &options),
            DynamicType::Arguments => classify_argument(&path, range, &options, false),
            DynamicType::Unknown => None,
        };

        match (base_style, style) {
            (Some(base_style), Some(style)) => {
                Some(mix_styles(&SpanStyle::Static(base_style.clone()), &style))
            }
            (Some(base_style), None) => Some(SpanStyle::Static(base_style.clone())),
            (None, style) => style,
        }
    }

    /// Collect dynamic highlighting options when a working directory is
    /// available
    fn dynamic_options<'a, P>(
        &'a self,
        request: &'a HighlightingRequest<'a, P>,
    ) -> Option<DynamicHighlightingOptions<'a>> {
        Some(DynamicHighlightingOptions {
            cursor: request.cursor,
            pwd: request.pwd?,
            cdpath: &request.cdpath,
            autocd: request.autocd_enabled,
            autocd_style: self.autocd_style,
            home_dir: &self.home_dir,
            theme: &self.theme,
            callables: self.dynamic_callables_enabled,
            arguments: self.dynamic_arguments_type,
            galiases: &request.galiases,
            resolve_nameddirs: request.resolve_nameddirs,
        })
    }

    /// Highlight token groups into `mixins`, skipping disabled group types
    fn extend_mixins(
        groups: Vec<DynamicTokenGroup>,
        command: &str,
        options: &DynamicHighlightingOptions,
        mixins: &mut Vec<Span>,
    ) {
        for g in groups {
            let dynamic_type = g.dynamic_type;
            if let Ok(group_spans) = g.highlight(command, options)
                && options.allows(dynamic_type)
            {
                mixins.extend(group_spans);
            }
        }
    }

    pub fn highlight<P>(&self, command: &str, request: &HighlightingRequest<P>) -> Result<Vec<Span>>
    where
        P: Fn(&Range<usize>) -> bool,
    {
        let start = Instant::now();

        let syntax = self.syntax_set.find_syntax_by_extension("sh").unwrap();

        let mut parse_state = ParseState::new(syntax);
        let syntect_highlighter = SyntectHighlighter::new(&self.syntect_theme);
        let mut highlight_state = HighlightState::new(&syntect_highlighter, ScopeStack::new());

        let mut dynamic_builder = DynamicTokenGroupBuilder::new(self.dynamic_scopes);
        let mut mixins = Vec::new();
        let mut regex_mixins = Vec::new();

        let dynamic_highlighting_options = self.dynamic_options(request);

        // fast path: skip group building when no dynamic feature is enabled
        let dynamic_highlighting_enabled = self.dynamic_callables_enabled
            || self.dynamic_arguments_type != DynamicConfigType::None;

        let mut char_offset = 0;
        let mut byte_offset = 0;
        let mut result = Vec::new();
        let mut history_expanded = HistoryExpanded::wrap(LinesWithEndings::from(command));
        if !request.history_expansions_enabled {
            history_expanded.disable();
        }

        while let Some((line, expansions)) = history_expanded.next(&highlight_state.path.scopes) {
            if line.len() > self.max_line_length {
                // skip lines that are too long
                byte_offset += line.len();
                continue;
            }

            if start.elapsed() > self.timeout {
                // stop if highlighting takes too long
                return Ok(result);
            }

            let ops = expansions.apply(parse_state.parse_line(&line, &self.syntax_set)?);
            let ranges =
                HighlightIterator::new(&mut highlight_state, &ops, &line, &syntect_highlighter);

            let mut i = char_offset;
            for r in ranges {
                if r.1.is_empty() {
                    continue;
                }

                // this is O(n) but necessary in case the command contains
                // multi-byte characters
                let len = r.1.chars().count();

                if let Some(scope) = self.scope_mapping.decode(&r.0.foreground) {
                    let range = i..i + len;
                    if (request.predicate)(&range)
                        && let Some(style) = resolve_static_style(scope, &self.theme)
                    {
                        result.push(Span {
                            start: range.start,
                            end: range.end,
                            style: SpanStyle::Static(style),
                        });
                    }
                }

                i += len;
            }

            // perform dynamic highlighting
            if dynamic_highlighting_enabled
                && let Some(dynamic_highlighting_options) = &dynamic_highlighting_options
            {
                let groups = dynamic_builder.build(&ops, byte_offset);
                Self::extend_mixins(groups, command, dynamic_highlighting_options, &mut mixins);
            }

            // perform regex highlighting
            regex_mixins.extend(self.highlight_regex(&line, char_offset)?);

            byte_offset += line.len();
            char_offset = i;
        }

        // perform dynamic highlighting for the remaining groups
        if dynamic_highlighting_enabled
            && let Some(dynamic_highlighting_options) = &dynamic_highlighting_options
        {
            let groups = dynamic_builder.finish(byte_offset);
            Self::extend_mixins(groups, command, dynamic_highlighting_options, &mut mixins);
        }

        // mix into result
        if !mixins.is_empty() {
            result = mix_spans(
                result,
                mixins
                    .into_iter()
                    .filter(|m| (request.predicate)(&(m.start..m.end)))
                    .collect(),
            );
        }

        // apply regex highlighting at the end to be able to override previous
        // spans
        if !regex_mixins.is_empty() {
            result = mix_spans(
                result,
                regex_mixins
                    .into_iter()
                    .filter(|m| (request.predicate)(&(m.start..m.end)))
                    .collect(),
            );
        }

        Ok(result)
    }

    pub fn tokenize(&self, command: &str) -> Result<Vec<Token>> {
        let syntax = self.syntax_set.find_syntax_by_extension("sh").unwrap();

        let mut offset = 0;
        let mut ps = ParseState::new(syntax);
        let mut result = Vec::new();
        let mut stack = Vec::new();
        let mut stash = Vec::new();
        let mut line_number = 0;
        let mut history_expanded = HistoryExpanded::wrap(LinesWithEndings::from(command));
        while let Some((line, expansions)) =
            history_expanded.next(&stack.iter().map(|(op, _, _, _)| *op).collect::<Vec<_>>())
        {
            let tokens = expansions.apply(ps.parse_line(&line, &self.syntax_set)?);

            for (i, s) in tokens {
                match s {
                    ScopeStackOp::Push(scope) => {
                        stack.push((
                            scope,
                            line_number + 1,
                            line[0..i].chars().count() + 1,
                            offset + i,
                        ));
                    }

                    ScopeStackOp::Pop(count) => {
                        for _ in 0..count {
                            let (scope, ln, col, start) = stack.pop().unwrap();
                            if offset + i >= start {
                                result.push(Token {
                                    context: TokenContext::Scope(scope.build_string()),
                                    line: ln,
                                    column: col,
                                    range: start..offset + i,
                                });
                            }
                        }
                    }

                    ScopeStackOp::Clear(clear_amount) => {
                        // similar to ::Pop, but store popped items in stash so
                        // we can restore them if necessary
                        let count = match clear_amount {
                            ClearAmount::TopN(n) => n.min(stack.len()),
                            ClearAmount::All => stack.len(),
                        };

                        let mut to_stash = Vec::new();
                        for _ in 0..count {
                            let (scope, ln, col, start) = stack.pop().unwrap();
                            if offset + i >= start {
                                result.push(Token {
                                    context: TokenContext::Scope(scope.build_string()),
                                    line: ln,
                                    column: col,
                                    range: start..offset + i,
                                });
                            }
                            to_stash.push((scope, ln, col, start));
                        }
                        stash.push(to_stash);
                    }

                    ScopeStackOp::Restore => {
                        // restore items from the stash (see ::Clear)
                        if let Some(mut s) = stash.pop() {
                            while let Some(e) = s.pop() {
                                stack.push(e);
                            }
                        }
                    }

                    ScopeStackOp::Noop => {}
                }
            }

            // Apply regular expressions. This has to happen at the end because
            // regular expressions override normal highlighting.
            result.extend(self.tokenize_regex(&line, offset, line_number)?);

            offset += line.len();
            line_number += 1;
        }

        // consume the remaining items on the stack
        while let Some((scope, ln, col, start)) = stack.pop() {
            result.push(Token {
                context: TokenContext::Scope(scope.build_string()),
                line: ln,
                column: col,
                range: start..command.len(),
            });
        }

        Ok(result)
    }

    /// Perform highlighting based on regular expressions from [`Self::regex`]
    fn highlight_regex(&self, line: &str, char_offset: usize) -> Result<Vec<Span>> {
        let mut result = Vec::new();

        // generate all spans
        for r in &self.regex {
            let regex = r.regex()?;

            let style0 = self.capture_to_style(&r.capture0);

            for captures in regex.captures_iter(line) {
                let captures = captures?;

                if let Some(c0) = captures.get(0)
                    && let Some(style0) = &style0
                {
                    result.push(Span {
                        start: c0.start(),
                        end: c0.end(),
                        style: SpanStyle::Static(style0.clone()),
                    });
                }

                // apply styles for capture groups in the order they were
                // specified in the regex
                for (i, (c, name)) in captures.iter().zip(regex.capture_names()).enumerate() {
                    let Some(c) = c else {
                        continue;
                    };

                    let cfg = match name {
                        Some(s) => r.captures.get(&RegexCaptureRef::GroupName(s.to_string())),
                        None => r.captures.get(&RegexCaptureRef::Index(i)),
                    };

                    if let Some(cfg) = cfg
                        && let Some(style) = self.capture_to_style(cfg)
                    {
                        result.push(Span {
                            start: c.start(),
                            end: c.end(),
                            style: SpanStyle::Static(style),
                        });
                    }
                }
            }
        }

        // make spans non-overlapping
        let mut result = flatten_spans(result);

        // incrementally convert byte offsets to char offsets
        let mut byte_index = 0;
        let mut char_index = char_offset;
        for s in &mut result {
            let before_len = line[byte_index..s.start].chars().count();
            let len = line[s.start..s.end].chars().count();
            byte_index = s.end;
            s.start = char_index + before_len;
            s.end = s.start + len;
            char_index = s.end;
        }

        Ok(result)
    }

    /// Perform tokenization based on regular expressions from [`Self::regex`]
    fn tokenize_regex(&self, line: &str, offset: usize, line_number: usize) -> Result<Vec<Token>> {
        let mut result = Vec::new();

        for r in &self.regex {
            let regex = r.regex()?;

            let style0 = self.capture_to_style(&r.capture0);

            for captures in regex.captures_iter(line) {
                let captures = captures?;

                if let Some(c0) = captures.get(0)
                    && let Some(style0) = &style0
                {
                    result.push(Token {
                        context: TokenContext::Regex {
                            pattern: r.pattern.clone(),
                            capture_group: None,
                            style: style0.clone(),
                        },
                        line: line_number + 1,
                        column: line[0..c0.start()].chars().count() + 1,
                        range: offset + c0.start()..offset + c0.end(),
                    });
                }

                // apply styles for capture groups in the order they were
                // specified in the regex
                for (i, (c, name)) in captures.iter().zip(regex.capture_names()).enumerate() {
                    let Some(c) = c else {
                        continue;
                    };

                    let cref = match name {
                        Some(s) => &RegexCaptureRef::GroupName(s.to_string()),
                        None => &RegexCaptureRef::Index(i),
                    };

                    let cfg = r.captures.get(cref);

                    if let Some(cfg) = cfg
                        && let Some(style) = self.capture_to_style(cfg)
                    {
                        result.push(Token {
                            context: TokenContext::Regex {
                                pattern: r.pattern.clone(),
                                capture_group: Some(cref.clone()),
                                style: style.clone(),
                            },
                            line: line_number + 1,
                            column: line[0..c.start()].chars().count() + 1,
                            range: offset + c.start()..offset + c.end(),
                        });
                    }
                }
            }
        }

        Ok(result)
    }

    /// Convert a [`RegexCaptureConfig`] to a [`StaticStyle`]. Return `None` if
    /// the config does not contain any styling.
    fn capture_to_style(&self, c: &RegexCaptureConfig) -> Option<StaticStyle> {
        // convert direct attributes to style if possible/necessary
        let mixin = if c.foreground.is_some()
            || c.background.is_some()
            || c.bold.is_some()
            || c.underline.is_some()
        {
            Some(StaticStyle {
                foreground_color: c.foreground.map(|c| c.to_ansi_color()),
                background_color: c.background.map(|c| c.to_ansi_color()),
                bold: c.bold,
                underline: c.underline,
            })
        } else {
            None
        };

        // resolve base scope
        if let Some(base_scope) = &c.base_scope
            && let Some(base_style) = resolve_static_style(base_scope, &self.theme)
        {
            // if there are direct attributes, mix them into the base style
            if let Some(mixin) = mixin {
                Some(mix_static_styles(&base_style, &mixin))
            } else {
                Some(base_style)
            }
        } else {
            // There is no base scope. Just use the direct attributes.
            mixin
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::{
        fmt::{Display, Formatter},
        fs::{self, Permissions},
        io::Write,
        os::unix::fs::PermissionsExt,
        path::PathBuf,
    };

    use crate::{color::Color, config::DynamicConfig};

    use super::*;
    use anyhow::Result;
    use insta::assert_snapshot;
    use pretty_assertions::assert_eq;
    use tabwriter::TabWriter;
    use tempfile::TempDir;

    pub fn test_config() -> HighlightingConfig {
        HighlightingConfig {
            theme: ThemeSource::File(concat!(env!("OUT_DIR"), "/test_theme.toml").to_string()),
            timeout: Duration::from_secs(3600),
            ..Default::default()
        }
    }

    pub struct TestCfg {
        highlighter: Highlighter,
        homedir: TempDir,
        tempdir: TempDir,
        pwd: String,
    }

    pub struct AssertableSpans {
        command: String,
        spans: Vec<Span>,
    }

    impl Display for AssertableSpans {
        fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
            let scopes = include!(concat!(env!("OUT_DIR"), "/scopes.rs"));

            writeln!(f, "{}\n", self.command)?;

            let mut tw = TabWriter::new(vec![]).minwidth(1);
            for span in &self.spans {
                write!(
                    tw,
                    "{}\t{}\t`{}`\t",
                    span.start,
                    span.end,
                    self.command
                        .chars()
                        .skip(span.start)
                        .take(span.end - span.start)
                        .collect::<String>()
                )
                .unwrap();
                match &span.style {
                    SpanStyle::Static(static_style) => {
                        if let Some(fg) = &static_style.foreground_color {
                            write!(
                                tw,
                                "{}",
                                scopes[fg.parse::<usize>().unwrap()]
                                    .strip_suffix(".shell")
                                    .unwrap()
                            )
                            .unwrap();
                        }
                        if let Some(bg) = &static_style.background_color {
                            if static_style.foreground_color.is_some() {
                                write!(tw, " + ").unwrap();
                            }
                            write!(
                                tw,
                                "{}",
                                scopes[bg.parse::<usize>().unwrap()]
                                    .strip_suffix(".shell")
                                    .unwrap()
                            )
                            .unwrap();
                        }
                    }

                    SpanStyle::Dynamic(dynamic_style) => match dynamic_style {
                        DynamicStyle::Callable {
                            parsed_callable, ..
                        } => {
                            write!(tw, "CALLABLE `{parsed_callable}`").unwrap();
                        }
                        DynamicStyle::Nameddir { parsed_path, .. } => {
                            write!(tw, "NAMEDDIR `{parsed_path}`").unwrap();
                        }
                    },
                }
                writeln!(tw).unwrap();
            }
            tw.flush().unwrap();

            let result = String::from_utf8(tw.into_inner().unwrap()).unwrap();
            write!(f, "{result}")?;

            Ok(())
        }
    }

    impl TestCfg {
        pub fn highlight(&self, command: &str) -> Result<AssertableSpans> {
            let request = HighlightingRequest::default().with_pwd(self.pwd.as_str());
            Ok(AssertableSpans {
                command: command.to_string(),
                spans: self.highlighter.highlight(command, &request)?,
            })
        }

        fn highlight_with_request<P>(
            &self,
            command: &str,
            request: HighlightingRequest<P>,
        ) -> Result<AssertableSpans>
        where
            P: Fn(&Range<usize>) -> bool,
        {
            Ok(AssertableSpans {
                command: command.to_string(),
                spans: self.highlighter.highlight(command, &request)?,
            })
        }

        pub fn touch_file(&self, name: &str) -> Result<PathBuf> {
            let test_path = self.tempdir.path().join(name);
            fs::write(&test_path, "test contents")?;
            Ok(test_path)
        }

        pub fn create_dir(&self, name: &str) -> Result<PathBuf> {
            let dest_path = self.tempdir.path().join(name);
            fs::create_dir_all(&dest_path)?;
            Ok(dest_path)
        }

        fn touch_script(&self, name: &str) -> Result<PathBuf> {
            let file_path = self.tempdir.path().join(name);
            fs::write(&file_path, "#!/bin/sh")?;
            fs::set_permissions(&file_path, Permissions::from_mode(0o755))?;
            Ok(file_path)
        }
    }

    fn test_cfg() -> Result<TestCfg> {
        test_cfg_with(test_config())
    }

    pub fn test_cfg_with(config: HighlightingConfig) -> Result<TestCfg> {
        let dir = tempfile::tempdir()?;
        let homedir = tempfile::tempdir()?;
        let pwd = dir.path().to_str().unwrap().to_owned();

        let highlighter = HighlighterBuilder::new(&config)
            .home_dir(homedir.path().to_str().unwrap().to_owned())
            .build()?;

        Ok(TestCfg {
            highlighter,
            homedir,
            tempdir: dir,
            pwd,
        })
    }

    /// Test if a simple `echo` command is highlighted correctly
    #[test]
    fn echo() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!(cfg.highlight("echo")?);

        Ok(())
    }

    #[test]
    fn path_with_emoji() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test🐑.txt")?;
        cfg.touch_file("🐑")?;

        assert_snapshot!(cfg.highlight(r#"cp🐑 "test🐑.txt" 🐑"#)?);

        Ok(())
    }

    #[test]
    fn dynamic_highlighting_disabled() -> Result<()> {
        let mut config = test_config();
        config.dynamic = DynamicConfig {
            callables: false,
            paths: DynamicConfigType::None,
        };
        let mut cfg = test_cfg_with(config)?;
        cfg.touch_file("test.txt")?;

        assert_snapshot!(
            "dynamic_highlighting_disabled__no_callables_no_paths",
            cfg.highlight("ls test.txt")?
        );

        let mut config = test_config();
        config.dynamic = DynamicConfig {
            callables: true,
            paths: DynamicConfigType::None,
        };
        cfg.highlighter = HighlighterBuilder::new(&config).build()?;

        assert_snapshot!(
            "dynamic_highlighting_disabled__no_paths",
            cfg.highlight("ls test.txt")?
        );

        config.dynamic = DynamicConfig {
            callables: false,
            paths: DynamicConfigType::default(),
        };
        cfg.highlighter = HighlighterBuilder::new(&config).build()?;

        assert_snapshot!(
            "dynamic_highlighting_disabled__no_callables",
            cfg.highlight("ls test.txt")?
        );

        Ok(())
    }

    /// Test if a command referring to a file is highlighted correctly
    #[test]
    fn argument_is_file() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test.txt")?;
        cfg.touch_file("test 1.txt")?;

        assert_snapshot!(
            "argument_is_file__simple",
            cfg.highlight("cp test.txt dest.txt")?
        );
        assert_snapshot!(
            "argument_is_file__double_quotes",
            cfg.highlight(r#"cp "test.txt" dest.txt"#)?
        );
        assert_snapshot!(
            "argument_is_file__spaces",
            cfg.highlight(r#"cp   "test.txt"   "dest.txt""#)?
        );
        assert_snapshot!(
            "argument_is_file__filename_with_spaces_is_not_a_path",
            cfg.highlight(r#"cp " test.txt" "dest.txt""#)?
        );
        assert_snapshot!(
            "argument_is_file__double_quotes_inside_filenames",
            cfg.highlight(r#"cp te"st.tx"t dest.txt"#)?
        );
        assert_snapshot!(
            "argument_is_file__double_quotes_test_1",
            cfg.highlight(r#"cp "test 1.txt" dest.txt"#)?
        );
        assert_snapshot!(
            "argument_is_file__escape_whitespace",
            cfg.highlight(r#"cp test\ 1.txt dest.txt"#)?
        );
        assert_snapshot!(
            "argument_is_file__single_quotes",
            cfg.highlight(r#"cp 'test.txt' dest.txt"#)?
        );
        assert_snapshot!(
            "argument_is_file__ansi_quotes",
            cfg.highlight(r#"cp $'test.txt' dest.txt"#)?
        );

        Ok(())
    }

    /// Test that a directory in callable position is highlighted correctly
    #[test]
    fn directory_in_callable_position() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.create_dir("mydir")?;

        // will be highlighted as a dynamic callable
        assert_snapshot!(
            "directory_in_callable_position__name",
            cfg.highlight("mydir")?
        );

        // will be highlighted as a dynamic callable
        assert_snapshot!(
            "directory_in_callable_position__dotslash_name",
            cfg.highlight("./mydir")?
        );

        // will be highlighted as a dynamic callable
        assert_snapshot!(
            "directory_in_callable_position__doesnotexist",
            cfg.highlight("doesnotexist")?
        );

        // will be highlighted as a dynamic callable
        assert_snapshot!(
            "directory_in_callable_position__dotslash_doesnotexist",
            cfg.highlight("./doesnotexist")?
        );

        Ok(())
    }

    /// Test that a directory in callable position is highlighted correctly with
    /// the autocd option enabled
    #[test]
    fn directory_in_callable_position_autocd() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.create_dir("mydir")?;
        let cdpath = tempfile::tempdir()?;
        fs::create_dir(cdpath.path().join("cdpathdir"))?;

        // will be highlighted as a command
        assert_snapshot!(
            "directory_in_callable_position_autocd__name",
            cfg.highlight_with_request(
                "mydir",
                HighlightingRequest::default()
                    .with_autocd(true)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        // will be highlighted as a command
        assert_snapshot!(
            "directory_in_callable_position_autocd__dotslash_name",
            cfg.highlight_with_request(
                "./mydir",
                HighlightingRequest::default()
                    .with_autocd(true)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        // will be highlighted as a command through cdpath
        assert_snapshot!(
            "directory_in_callable_position_autocd__cdpath_name",
            cfg.highlight_with_request(
                "cdpathdir",
                HighlightingRequest::default()
                    .with_autocd(true)
                    .with_pwd(cfg.pwd.as_str())
                    .with_cdpath(vec![cdpath.path().to_str().unwrap()]),
            )?
        );

        // will be highlighted as a dynamic callable
        assert_snapshot!(
            "directory_in_callable_position_autocd__doesnotexist",
            cfg.highlight_with_request(
                "doesnotexist",
                HighlightingRequest::default()
                    .with_autocd(true)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        // will be highlighted as a dynamic callable
        assert_snapshot!(
            "directory_in_callable_position_autocd__dotslash_doesnotexist",
            cfg.highlight_with_request(
                "./doesnotexist",
                HighlightingRequest::default()
                    .with_autocd(true)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        Ok(())
    }

    /// Test that a directory in callable position is highlighted correctly with
    /// partial dynamic highlighting (with or without the autocd option)
    #[test]
    fn directory_in_callable_position_partial() -> Result<()> {
        let mut config = test_config();
        config.dynamic = DynamicConfig {
            callables: true,
            paths: DynamicConfigType::Partial,
        };
        let cfg = test_cfg_with(config)?;
        cfg.create_dir("mydir")?;

        // will be highlighted as a directory
        assert_snapshot!(
            "directory_in_callable_position_partial__partial_name_autocd",
            cfg.highlight_with_request(
                "myd",
                HighlightingRequest::default()
                    .with_autocd(true)
                    .with_cursor(3)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        // will be highlighted as a dynamic callable
        assert_snapshot!(
            "directory_in_callable_position_partial__partial_name",
            cfg.highlight_with_request(
                "myd",
                HighlightingRequest::default()
                    .with_autocd(false)
                    .with_cursor(3)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        // will be highlighted as a directory
        assert_snapshot!(
            "directory_in_callable_position_partial__full_name_autocd",
            cfg.highlight_with_request(
                "mydir",
                HighlightingRequest::default()
                    .with_autocd(true)
                    .with_cursor(5)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        // will be highlighted as a dynamic callable
        assert_snapshot!(
            "directory_in_callable_position_partial__full_name",
            cfg.highlight_with_request(
                "mydir",
                HighlightingRequest::default()
                    .with_autocd(false)
                    .with_cursor(5)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        // will be highlighted as a directory
        assert_snapshot!(
            "directory_in_callable_position_partial__partial_dotslash_name_autocd",
            cfg.highlight_with_request(
                "./myd",
                HighlightingRequest::default()
                    .with_autocd(true)
                    .with_cursor(5)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        // will be highlighted as a dynamic callable
        assert_snapshot!(
            "directory_in_callable_position_partial__partial_dotslash_name",
            cfg.highlight_with_request(
                "./myd",
                HighlightingRequest::default()
                    .with_autocd(false)
                    .with_cursor(5)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        // will be highlighted as a directory
        assert_snapshot!(
            "directory_in_callable_position_partial__full_dotslash_name_autocd",
            cfg.highlight_with_request(
                "./mydir",
                HighlightingRequest::default()
                    .with_autocd(true)
                    .with_cursor(7)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        Ok(())
    }

    /// Test if a command referring to a directory is highlighted correctly
    #[test]
    fn argument_is_directory() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test.txt")?;
        cfg.create_dir("dest")?;

        assert_snapshot!(
            "argument_is_directory__simple",
            cfg.highlight("cp test.txt dest")?
        );

        Ok(())
    }

    /// Test global aliases in argument position
    #[test]
    fn global_alias_is_highlighted_in_argument_position() -> Result<()> {
        let cfg = test_cfg()?;
        let request = || {
            HighlightingRequest::default()
                .with_pwd(cfg.pwd.as_str())
                .with_galiases(vec!["C", "L"])
        };

        // a global alias is highlighted with the alias scope
        assert_snapshot!(
            "global_alias__argument",
            cfg.highlight_with_request("git log C", request())?
        );

        // a word that only partially matches is not highlighted
        assert_snapshot!(
            "global_alias__partial_word_no_match",
            cfg.highlight_with_request("git logCC", request())?
        );

        // quoted words are not expanded by Zsh and thus not highlighted
        assert_snapshot!(
            "global_alias__single_quoted_no_match",
            cfg.highlight_with_request("echo 'C'", request())?
        );
        assert_snapshot!(
            "global_alias__double_quoted_no_match",
            cfg.highlight_with_request("echo \"C\"", request())?
        );

        // words with adjacent empty quotes are not expanded either
        assert_snapshot!(
            "global_alias__adjacent_empty_quotes_no_match",
            cfg.highlight_with_request("echo C\"\"", request())?
        );
        assert_snapshot!(
            "global_alias__leading_empty_quotes_no_match",
            cfg.highlight_with_request("echo ''C", request())?
        );

        // escaped words are not expanded by Zsh and thus not highlighted
        assert_snapshot!(
            "global_alias__escaped_no_match",
            cfg.highlight_with_request("echo \\C", request())?
        );

        // a global alias takes precedence over an existing file
        cfg.touch_file("C")?;
        assert_snapshot!(
            "global_alias__existing_file",
            cfg.highlight_with_request("ls C", request())?
        );

        // matches inside a command substitution as well
        assert_snapshot!(
            "global_alias__command_substitution",
            cfg.highlight_with_request("echo $(ls C) L", request())?
        );

        Ok(())
    }

    /// Test that global aliases require galiases to be set on the request
    #[test]
    fn global_alias_requires_galiases_to_be_configured() -> Result<()> {
        let cfg = test_cfg()?;

        let without_galiases = cfg.highlight("git log C")?;
        assert!(!without_galiases.spans.iter().any(|span| span.start == 8));

        let request = HighlightingRequest::default()
            .with_pwd(cfg.pwd.as_str())
            .with_galiases(vec!["C"]);
        let with_galiases = cfg.highlighter.highlight("git log C", &request)?;
        assert!(with_galiases.iter().any(|span| span.start == 8));

        Ok(())
    }

    /// Test that global aliases follow the callables switch, not the paths one
    #[test]
    fn global_alias_respects_dynamic_config() -> Result<()> {
        let mut config = test_config();
        config.dynamic = DynamicConfig {
            callables: true,
            paths: DynamicConfigType::None,
        };
        let cfg = test_cfg_with(config)?;
        let request = HighlightingRequest::default()
            .with_pwd(cfg.pwd.as_str())
            .with_galiases(vec!["C"]);

        assert_snapshot!(
            "global_alias__paths_disabled",
            cfg.highlight_with_request("ls C file", request)?
        );

        let mut config = test_config();
        config.dynamic = DynamicConfig {
            callables: false,
            paths: DynamicConfigType::None,
        };
        let cfg = test_cfg_with(config)?;
        let request = HighlightingRequest::default()
            .with_pwd(cfg.pwd.as_str())
            .with_galiases(vec!["C"]);

        assert_snapshot!(
            "global_alias__callables_disabled",
            cfg.highlight_with_request("ls C file", request)?
        );

        // callables disabled suppresses global aliases even with paths enabled
        let mut config = test_config();
        config.dynamic = DynamicConfig {
            callables: false,
            paths: DynamicConfigType::Complete,
        };
        let cfg = test_cfg_with(config)?;
        cfg.touch_file("file")?;
        let request = HighlightingRequest::default()
            .with_pwd(cfg.pwd.as_str())
            .with_galiases(vec!["C"]);

        assert_snapshot!(
            "global_alias__callables_disabled_paths_enabled",
            cfg.highlight_with_request("ls C file", request)?
        );

        Ok(())
    }

    #[test]
    fn cdpath_only_applies_to_cd_commands() -> Result<()> {
        let cfg = test_cfg()?;
        let cdpath = tempfile::tempdir()?;
        fs::create_dir(cdpath.path().join("dest"))?;
        let request = HighlightingRequest::default()
            .with_pwd(cfg.pwd.as_str())
            .with_cdpath(vec![cdpath.path().to_str().unwrap()]);

        let cd = cfg.highlighter.highlight("cd dest", &request)?;
        assert!(cd.iter().any(|span| span.start == 3 && span.end == 7));

        let end_of_options = cfg.highlighter.highlight("cd -- dest", &request)?;
        assert!(
            end_of_options
                .iter()
                .any(|span| span.start == 6 && span.end == 10)
        );

        let cp = cfg.highlighter.highlight("cp dest", &request)?;
        assert!(!cp.iter().any(|span| span.start == 3 && span.end == 7));

        fs::write(PathBuf::from(&cfg.pwd).join("file"), "content")?;

        let file = cfg.highlighter.highlight("cd file", &request)?;
        assert!(!file.iter().any(|span| span.start == 3 && span.end == 7));

        let relative_file = cfg.highlighter.highlight("cd ./file", &request)?;
        assert!(
            !relative_file
                .iter()
                .any(|span| span.start == 3 && span.end == 9)
        );

        Ok(())
    }

    /// Test that a single token can be highlighted correctly as either a
    /// callable, a directory, or a file, according to the context in which it
    /// is interpreted.
    #[test]
    fn distinguish_cwd_file_from_cdpath_directory() -> Result<()> {
        let cfg = test_cfg()?;
        let projects = cfg.tempdir.path().join("projects");
        let pwd = projects.join("zsh-patina/target/debug");
        fs::create_dir_all(&pwd)?;
        let exec = pwd.join("zsh-patina");
        fs::write(&exec, "#!/bin/sh")?;
        fs::set_permissions(&exec, Permissions::from_mode(0o755))?;
        let request = || {
            HighlightingRequest::default()
                .with_pwd(pwd.to_str().unwrap())
                .with_cdpath(vec![projects.to_str().unwrap()])
        };

        assert_snapshot!(
            "distinguish_cwd_file_from_cdpath_directory__callable",
            cfg.highlight_with_request("zsh-patina --version", request())?
        );
        assert_snapshot!(
            "distinguish_cwd_file_from_cdpath_directory__file_arg",
            cfg.highlight_with_request("ls zsh-patina", request())?
        );
        assert_snapshot!(
            "distinguish_cwd_file_from_cdpath_directory__cd_arg",
            cfg.highlight_with_request("cd zsh-patina", request())?
        );
        assert_snapshot!(
            "distinguish_cwd_file_from_cdpath_directory__expansion_command",
            cfg.highlight_with_request("ls $(cd zsh-patina; pwd; cd ..) zsh-patina", request())?
        );

        Ok(())
    }

    #[test]
    fn argument_is_partial_file() -> Result<()> {
        let mut config = test_config();
        config.dynamic = DynamicConfig {
            callables: true,
            paths: DynamicConfigType::Partial,
        };
        let cfg = test_cfg_with(config)?;
        cfg.touch_file("test.txt")?;

        let request = HighlightingRequest::default()
            .with_cursor(5)
            .with_pwd(cfg.pwd.as_str());

        assert_snapshot!(
            "argument_is_partial_file__simple",
            AssertableSpans {
                command: "ls te".to_string(),
                spans: cfg.highlighter.highlight("ls te", &request)?,
            }
        );

        Ok(())
    }

    #[test]
    fn argument_is_partial_directory() -> Result<()> {
        let mut config = test_config();
        config.dynamic = DynamicConfig {
            callables: true,
            paths: DynamicConfigType::Partial,
        };
        let cfg = test_cfg_with(config)?;
        cfg.create_dir("dest")?;

        let request = HighlightingRequest::default()
            .with_cursor(5)
            .with_pwd(cfg.pwd.as_str());

        assert_snapshot!(
            "argument_is_partial_directory__simple",
            AssertableSpans {
                command: "rm de".to_string(),
                spans: cfg.highlighter.highlight("rm de", &request)?,
            }
        );

        Ok(())
    }

    /// Test if a command starting with a tilde is highlighted correctly
    #[test]
    fn command_with_tilde() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!(
            "command_with_tilde__tilde",
            cfg.highlight("~")?
                .to_string()
                .replace(cfg.homedir.path().to_str().unwrap(), "<HOME>")
        );
        assert_snapshot!(
            "command_with_tilde__tilde_slash",
            cfg.highlight("~/")?
                .to_string()
                .replace(cfg.homedir.path().to_str().unwrap(), "<HOME>")
        );
        assert_snapshot!(
            "command_with_tilde__tilde_command",
            cfg.highlight("~ echo")?
                .to_string()
                .replace(cfg.homedir.path().to_str().unwrap(), "<HOME>")
        );
        assert_snapshot!(
            "command_with_tilde__doesnotexist",
            cfg.highlight("~doesnotexist")?
                .to_string()
                .replace(cfg.homedir.path().to_str().unwrap(), "<HOME>")
        );
        assert_snapshot!(
            "command_with_tilde__double_quoted",
            cfg.highlight(r#""~""#)?
                .to_string()
                .replace(cfg.homedir.path().to_str().unwrap(), "<HOME>")
        );
        assert_snapshot!(
            "command_with_tilde__double_quoted_slash",
            cfg.highlight(r#""~/""#)?
                .to_string()
                .replace(cfg.homedir.path().to_str().unwrap(), "<HOME>")
        );

        Ok(())
    }

    /// Test if a path starting with a tilde is highlighted correctly
    #[test]
    fn path_with_tilde() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test.txt")?;

        assert_snapshot!("path_with_tilde__simple", cfg.highlight("ls ~")?);
        assert_snapshot!("path_with_tilde__simple_slash", cfg.highlight("ls ~/")?);
        assert_snapshot!(
            "path_with_tilde__with_file",
            cfg.highlight("ls ~/ test.txt")?
        );
        assert_snapshot!(
            "path_with_tilde__double_quoted",
            cfg.highlight(r#"ls "~/""#)?
        );
        assert_snapshot!("path_with_tilde__single_quoted", cfg.highlight("ls '~/'")?);
        assert_snapshot!("path_with_tilde__ansi_quoted", cfg.highlight("ls $'~/'")?);
        assert_snapshot!(
            "path_with_tilde__path_does_not_exist",
            cfg.highlight("ls ~/this/path/does/not/exist")?
        );
        assert_snapshot!(
            "path_with_tilde__path_with_tilde_does_not_exist",
            cfg.highlight("ls test/~/")?
        );

        Ok(())
    }

    /// Test if named directories are deferred for resolution by the client
    #[test]
    fn named_directory() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!(
            "named_directory__argument",
            cfg.highlight_with_request(
                "ls ~named/test.txt",
                HighlightingRequest::default()
                    .with_pwd(cfg.pwd.as_str())
                    .with_nameddirs(true),
            )?
        );
        assert_snapshot!(
            "named_directory__callable",
            cfg.highlight_with_request(
                "~named/test.sh",
                HighlightingRequest::default()
                    .with_pwd(cfg.pwd.as_str())
                    .with_nameddirs(true),
            )?
        );

        Ok(())
    }

    #[test]
    fn path_followed_by_parameter() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test.txt")?;

        assert_snapshot!(
            "path_followed_by_parameter__simple",
            cfg.highlight("foo test.txt -C")?
        );

        Ok(())
    }

    #[test]
    fn two_commands_followed_by_comment() -> Result<()> {
        let cfg = test_cfg()?;

        // two commands referring two shell scripts that don't exist
        assert_snapshot!(
            "two_commands_followed_by_comment__shell_scripts_do_not_exist",
            cfg.highlight("~/foo/a.sh && ~/foo/b.sh")?
                .to_string()
                .replace(cfg.homedir.path().to_str().unwrap(), "<HOME>")
        );

        // two commands followed by a comment
        assert_snapshot!(
            "two_commands_followed_by_comment__with_comment",
            cfg.highlight("~/foo/a.sh && ~/foo/b.sh # comment")?
                .to_string()
                .replace(cfg.homedir.path().to_str().unwrap(), "<HOME>")
        );

        // two commands but the second path is invalid
        assert_snapshot!(
            "two_commands_followed_by_comment__second_invalid",
            cfg.highlight("~/foo/a.sh && ~/foo/b.sh# comment")?
                .to_string()
                .replace(cfg.homedir.path().to_str().unwrap(), "<HOME>")
        );

        Ok(())
    }

    #[test]
    fn redirection() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test.txt")?;

        assert_snapshot!(
            "redirection__simple",
            cfg.highlight("echo hello > test.txt")?
        );
        assert_snapshot!(
            "redirection__no_spaces",
            cfg.highlight("echo hello>test.txt")?
        );
        assert_snapshot!(
            "redirection__with_env_var_before_string",
            cfg.highlight("echo ${FOO}hello>test.txt")?
        );
        assert_snapshot!(
            "redirection__with_env_var_after_string",
            cfg.highlight("echo hello$FOO>test.txt")?
        );

        Ok(())
    }

    /// See https://github.com/michel-kraemer/zsh-patina/issues/128
    #[test]
    fn redirection_numeric() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test.txt")?;

        assert_snapshot!("redirection__numeric", cfg.highlight("echo hello > 2")?);
        assert_snapshot!(
            "redirection__numeric_stderr",
            cfg.highlight("echo hello >&2")?
        );
        assert_snapshot!(
            "redirection__numeric_stdout",
            cfg.highlight("echo hello 2>&1")?
        );
        assert_snapshot!(
            "redirection__numeric_stderr_to_file",
            cfg.highlight("echo hello 2> file")?
        );
        assert_snapshot!(
            "redirection__numeric_date",
            cfg.highlight("echo hello >& 2026-11.log")?
        );
        assert_snapshot!("redirection__numeric_close", cfg.highlight("exec 3>&-")?);
        assert_snapshot!(
            "redirection__numeric_number_before_redirection",
            cfg.highlight("echo hello2 > file")?
        );
        assert_snapshot!(
            "redirection__numeric_number_before_redirection2",
            cfg.highlight("echo hello2> file")?
        );
        assert_snapshot!(
            "redirection__numeric_number_before_redirection3",
            cfg.highlight("echo foo2>&1")?
        );
        assert_snapshot!(
            "redirection__numeric_number_before_redirection_with_quotes",
            cfg.highlight(r#"echo "a"2>f"#)?
        );
        assert_snapshot!(
            "redirection__numeric_number_before_redirection_var",
            cfg.highlight("echo $x2>f")?
        );
        assert_snapshot!(
            "redirection__numeric_fd_after_semicolon",
            cfg.highlight("echo hi;2>f")?
        );
        assert_snapshot!(
            "redirection__numeric_fd_after_logical",
            cfg.highlight("echo a&&2>f b")?
        );
        assert_snapshot!(
            "redirection__numeric_fd_in_parens",
            cfg.highlight("(2>f cmd)")?
        );
        assert_snapshot!(
            "redirection__numeric_fd_in_backticks",
            cfg.highlight("echo `2>f cmd`")?
        );
        assert_snapshot!(
            "redirection__numeric_here_string1",
            cfg.highlight("echo foo2<<< x")?
        );
        assert_snapshot!(
            "redirection__numeric_here_string2",
            cfg.highlight("cat 2<<< x")?
        );
        assert_snapshot!(
            "redirection__numeric_heredoc1",
            cfg.highlight("cat foo2<<EOF\nhello\nEOF")?
        );
        assert_snapshot!(
            "redirection__numeric_heredoc2",
            cfg.highlight("cat foo2<<-'EOF'\nhello\nEOF")?
        );
        assert_snapshot!(
            "redirection__numeric_heredoc3",
            cfg.highlight("cat foo 2<<EOF\nhello\nEOF")?
        );
        assert_snapshot!(
            "redirection__numeric_heredoc4",
            cfg.highlight("cat foo 2<<-'EOF'\nhello\nEOF")?
        );

        Ok(())
    }

    #[test]
    fn double_quoted_callable() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("double_quoted_callable__simple", cfg.highlight(r#""ls""#)?);
        assert_snapshot!("double_quoted_callable__inside", cfg.highlight(r#"l"s""#)?);

        cfg.touch_script("script.sh")?;

        assert_snapshot!(
            "double_quoted_callable__script",
            cfg.highlight(r#""./script.sh""#)?
        );

        cfg.create_dir("foo/bar")?;

        assert_snapshot!(
            "double_quoted_callable__dir",
            cfg.highlight(r#"foo/"bar"/"#)?
        );

        Ok(())
    }

    #[test]
    fn escape_unquoted_at_beginning() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test.txt")?;
        cfg.touch_script("script.sh")?;
        cfg.touch_script("s")?;

        assert_snapshot!(
            "escape_unquoted_at_beginning__escape_script",
            cfg.highlight(r"\script.sh")?
        );
        assert_snapshot!(
            "escape_unquoted_at_beginning__escape_dot",
            cfg.highlight(r"\./script.sh")?
        );

        // parser cannot differentiate between normal unquoted character escapes
        // and those that are at the beginning of a callable
        assert_snapshot!(
            "escape_unquoted_at_beginning__escape_s",
            cfg.highlight(r"\s")?
        );

        assert_snapshot!(
            "escape_unquoted_at_beginning__escape_file",
            cfg.highlight(r"touch \test.txt")?
        );

        Ok(())
    }

    #[test]
    fn path_with_escape_unquoted() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!(
            "path_with_escape_unquoted__does_not_exist",
            cfg.highlight(r"cp test\u2580.txt dest.txt")?
        );

        cfg.touch_file("testu2580.txt")?;

        assert_snapshot!(
            "path_with_escape_unquoted__exists",
            cfg.highlight(r"cp test\u2580.txt dest.txt")?
        );

        Ok(())
    }

    #[test]
    fn path_with_escape_quoted() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test▀.txt")?;
        cfg.touch_file("test  1.txt")?;

        assert_snapshot!(
            "path_with_escape_quoted__unicode_unquoted",
            cfg.highlight(r"cp test\u2580.txt dest.txt")?
        );
        assert_snapshot!(
            "path_with_escape_quoted__unicode_double_quoted",
            cfg.highlight(r#"cp "test\u2580.txt" dest.txt"#)?
        );
        assert_snapshot!(
            "path_with_escape_quoted__unicode_single_quoted",
            cfg.highlight(r#"cp 'test\u2580.txt' dest.txt"#)?
        );
        assert_snapshot!(
            "path_with_escape_quoted__unicode_ansi_quoted",
            cfg.highlight(r#"cp $'test\u2580.txt' dest.txt"#)?
        );
        assert_snapshot!(
            "path_with_escape_quoted__whitespace_unquoted",
            cfg.highlight(r#"cp test\ \ 1.txt dest.txt"#)?
        );
        assert_snapshot!(
            "path_with_escape_quoted__whitespace_double_quoted",
            cfg.highlight(r#"cp "test\ \ 1.txt" dest.txt"#)?
        );
        assert_snapshot!(
            "path_with_escape_quoted__whitespace_ansi_quoted",
            cfg.highlight(r#"cp $'test\ \ 1.txt' dest.txt"#)?
        );
        assert_snapshot!(
            "path_with_escape_quoted__hex_ansi_quoted",
            cfg.highlight(r#"cp $'test\x20\x201.txt' dest.txt"#)?
        );
        assert_snapshot!(
            "path_with_escape_quoted__hex_ansi_quoted_inside",
            cfg.highlight(r#"cp test$'\x20\x20'1.txt dest.txt"#)?
        );

        Ok(())
    }

    #[test]
    fn command_with_multibyte_escape() -> Result<()> {
        let cfg = test_cfg()?;
        let subdir = cfg.create_dir("sub")?;
        let test_path = subdir.join("test😎.sh");
        fs::write(&test_path, "#!/bin/sh")?;
        fs::set_permissions(&test_path, Permissions::from_mode(0o755))?;

        assert_snapshot!(
            "command_with_multibyte_escape__all_hex",
            cfg.highlight(r"$'sub/test\xF0\x9F\x98\x8E.sh'")?
        );
        assert_snapshot!(
            "command_with_multibyte_escape__with_oct",
            cfg.highlight(r"$'sub/test\xF0\237\x98\x8E.sh'")?
        );

        Ok(())
    }

    #[test]
    fn path_with_multibyte_escape() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test😎.txt")?;

        assert_snapshot!(
            "path_with_multibyte_escape__all_hex",
            cfg.highlight(r"cp $'test\xF0\x9F\x98\x8E.txt' dest.txt")?
        );
        assert_snapshot!(
            "path_with_multibyte_escape__with_oct",
            cfg.highlight(r"cp $'test\xF0\237\x98\x8E.txt' dest.txt")?
        );

        Ok(())
    }

    #[test]
    fn multiline() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test.txt")?;

        assert_snapshot!(
            "multiline__commit",
            cfg.highlight(
                "foo commit -m \"This is\na multi-line commit\nmessage\" && touch test.txt"
            )?
        );

        Ok(())
    }

    #[test]
    fn path_with_env_variable() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test.txt")?;
        cfg.touch_file("test.txt$FOOBAR")?;

        assert_snapshot!(
            "path_with_env_variable__after_file",
            cfg.highlight(r"ls test.txt$FOOBAR")?
        );
        assert_snapshot!(
            "path_with_env_variable__before_file",
            cfg.highlight(r"ls ${FOOBAR}test.txt test.txt")?
        );
        assert_snapshot!(
            "path_with_env_variable__inside_file_does_not_exist",
            cfg.highlight(r"ls test.txt${FOOBAR}test.txt test.txt")?
        );

        Ok(())
    }

    #[test]
    fn path_with_command_substitution() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.touch_file("test.txt")?;
        cfg.touch_file("test.txtFOOBAR")?;

        assert_snapshot!(
            "path_with_command_substitution__does_not_exist",
            cfg.highlight(r"ls test.txt$(echo FOOBAR)")?
        );

        cfg.touch_file("FOOBAR")?;

        assert_snapshot!(
            "path_with_command_substitution__exists",
            cfg.highlight(r"ls test.txt$(echo FOOBAR)")?
        );

        cfg.touch_file("test2.txt")?;

        assert_snapshot!(
            "path_with_command_substitution__two_files",
            cfg.highlight(r"ls test.txt test.txt$(echo FOOBAR) test2.txt")?
        );

        Ok(())
    }

    #[test]
    fn keyword_dash() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("keyword_dash__foobar", cfg.highlight(r"- foobar")?);

        Ok(())
    }

    #[test]
    fn builtin() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("builtin__echo", cfg.highlight(r"builtin echo")?);

        Ok(())
    }

    #[test]
    fn command() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("command__echo", cfg.highlight(r"command echo")?);
        assert_snapshot!("command__p", cfg.highlight(r"command -p echo")?);
        assert_snapshot!(
            "command__p_with_file",
            cfg.highlight("command -p echo file")?
        );
        assert_snapshot!(
            "command__p_with_double_quoted_file",
            cfg.highlight(r#"command -p echo "file""#)?
        );
        assert_snapshot!(
            "command__p_command_with_bigv",
            cfg.highlight("command -p echo -V file")?
        );
        assert_snapshot!("command__v", cfg.highlight("command -v echo")?);
        assert_snapshot!(
            "command__v_two_commands",
            cfg.highlight("command -v echo file")?
        );
        assert_snapshot!(
            "command__v_two_commands_double_quoted",
            cfg.highlight(r#"command -v echo "file""#)?
        );
        assert_snapshot!("command__bigv", cfg.highlight("command -V echo")?);
        assert_snapshot!(
            "command__bigv_two_commands",
            cfg.highlight("command -V echo file")?
        );
        assert_snapshot!(
            "command__p_bigv_two_commands",
            cfg.highlight("command -p -V echo file")?
        );
        assert_snapshot!(
            "command__bigv_p_two_commands",
            cfg.highlight("command -V -p echo file")?
        );
        assert_snapshot!(
            "command__bigv_command_with_p",
            cfg.highlight("command -V echo -p file")?
        );
        assert_snapshot!("command__p_v_bigv", cfg.highlight("command -pvV echo")?);
        assert_snapshot!(
            "command__p_v_bigv_two_commands",
            cfg.highlight("command -pvV echo file")?
        );
        assert_snapshot!("command__end_of_options", cfg.highlight("command -- echo")?);
        assert_snapshot!(
            "command__p_end_of_options",
            cfg.highlight("command -p -- echo")?
        );
        assert_snapshot!(
            "command__v_end_of_options_two_commands",
            cfg.highlight("command -v -- echo file")?
        );

        Ok(())
    }

    #[test]
    fn exec() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("exec__foobar", cfg.highlight("exec foobar")?);
        assert_snapshot!("exec__c", cfg.highlight("exec -c foobar")?);
        assert_snapshot!("exec__l", cfg.highlight("exec -l foobar")?);
        assert_snapshot!("exec__cl", cfg.highlight("exec -cl foobar")?);
        assert_snapshot!("exec__a", cfg.highlight("exec -a zsh foobar $0")?);
        assert_snapshot!(
            "exec__a_double_quoted",
            cfg.highlight(r#"exec -a "zsh" foobar $0"#)?
        );
        assert_snapshot!("exec__c_a", cfg.highlight("exec -c -a zsh foobar $0")?);
        assert_snapshot!("exec__c_a_l", cfg.highlight("exec -c -a zsh -l foobar $0")?);
        assert_snapshot!("exec__ca", cfg.highlight("exec -ca zsh foobar $0")?);
        assert_snapshot!("exec__end_of_options", cfg.highlight("exec -- foobar")?);
        assert_snapshot!(
            "exec__subshell",
            cfg.highlight(r#"(exec -a foobar -- zsh -c 'echo "$0"')"#)?
        );
        assert_snapshot!(
            "exec__subshell_a_is_double_dash",
            cfg.highlight(r#"(exec -a -- zsh -c 'echo "$0"')"#)?
        );
        assert_snapshot!(
            "exec__subshell_a_is_double_dash_end_of_options",
            cfg.highlight(r#"(exec -a -- -- zsh -c 'echo "$0"')"#)?
        );

        Ok(())
    }

    #[test]
    fn noglob() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("noglob__toml", cfg.highlight("noglob ls *.toml")?);

        Ok(())
    }

    #[test]
    fn repeat() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("repeat__5", cfg.highlight("repeat 5 echo Hello")?);
        assert_snapshot!(
            "repeat__expression",
            cfg.highlight("repeat 1+9/2 echo Hello")?
        );
        assert_snapshot!(
            "repeat__do_done",
            cfg.highlight("repeat 1 do; echo Hello; done")?
        );
        assert_snapshot!(
            "repeat__missing_number",
            cfg.highlight("repeat echo Hello")?
        );
        assert_snapshot!(
            "repeat__missing_number_do_done",
            cfg.highlight("repeat do; echo Hello; done")?
        );

        Ok(())
    }

    #[test]
    fn time() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("time__sleep", cfg.highlight("time sleep 2")?);

        // see https://github.com/michel-kraemer/zsh-patina/issues/120
        assert_snapshot!(
            "time__with_var",
            cfg.highlight("time VAR=value sh -c 'echo $VAR'")?
        );

        Ok(())
    }

    #[test]
    fn nocorrect() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("nocorrect__typo", cfg.highlight("nocorrect slep 2")?);

        // see https://github.com/michel-kraemer/zsh-patina/issues/120
        assert_snapshot!(
            "nocorrect__with_var",
            cfg.highlight("nocorrect VAR=value sh -c 'echo $VAR'")?
        );

        Ok(())
    }

    #[test]
    fn pipeline_negation() -> Result<()> {
        let cfg = test_cfg()?;

        // see https://github.com/michel-kraemer/zsh-patina/issues/129
        assert_snapshot!("pipeline_negation__at_start", cfg.highlight("! [ -t 1 ]")?);
        assert_snapshot!(
            "pipeline_negation__after_and",
            cfg.highlight("x && ! true")?
        );
        assert_snapshot!("pipeline_negation__after_or", cfg.highlight("x || ! true")?);
        assert_snapshot!(
            "pipeline_negation__in_command_substitution",
            cfg.highlight("echo $(! true)")?
        );
        assert_snapshot!(
            "pipeline_negation__after_while",
            cfg.highlight("while ! true; do :; done")?
        );
        assert_snapshot!(
            "pipeline_negation__after_until",
            cfg.highlight("until ! x; do :; done")?
        );
        assert_snapshot!(
            "pipeline_negation__after_time",
            cfg.highlight("time ! true")?
        );
        assert_snapshot!(
            "pipeline_negation__as_argument",
            cfg.highlight("echo hi! ! x")?
        );

        Ok(())
    }

    #[test]
    fn select() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!(
            "select__simple",
            cfg.highlight("select x in a b c; do echo $x; done")?
        );
        assert_snapshot!(
            "select__without_list",
            cfg.highlight("select x; do echo $x; done")?
        );
        assert_snapshot!(
            "select__with_break",
            cfg.highlight("select x in a b; do break; done")?
        );
        assert_snapshot!(
            "select__newlines_instead_of_semicolons",
            cfg.highlight("select x in a b\ndo\necho $x\ndone")?
        );
        assert_snapshot!(
            "select__with_case",
            cfg.highlight("select x in a b; do case $x in a) echo yes;; esac; done")?
        );

        Ok(())
    }

    #[test]
    fn foreach() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!(
            "foreach__simple",
            cfg.highlight("foreach x (a b c); echo $x; end")?
        );
        assert_snapshot!(
            "foreach__newlines_instead_of_semicolons",
            cfg.highlight("foreach x (a b c)\necho $x\nend")?
        );
        assert_snapshot!(
            "foreach__with_break",
            cfg.highlight("foreach x (a b c);echo $x; break ; end")?
        );

        Ok(())
    }

    #[test]
    fn doas() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!(
            "doas__n_u_c",
            cfg.highlight("doas -n -u root -C doas.conf ls")?
        );

        cfg.touch_file("doas.conf")?;

        assert_snapshot!(
            "doas__n_u_c_conf_file_exists",
            cfg.highlight("doas -n -uroot -Cdoas.conf -- ls")?
        );

        Ok(())
    }

    #[test]
    fn env() -> Result<()> {
        let cfg = test_cfg()?;
        cfg.create_dir("mydir")?;

        assert_snapshot!("env__i", cfg.highlight("env -i ls")?);
        assert_snapshot!(
            "env__ignore_environment",
            cfg.highlight("env --ignore-environment ls")?
        );
        assert_snapshot!("env__double_i", cfg.highlight("env -ii ls")?);
        assert_snapshot!(
            "env__c_existing_directory",
            cfg.highlight("env -C mydir ls")?
        );
        assert_snapshot!(
            "env__c_missing_directory",
            cfg.highlight("env -C foobar ls")?
        );
        assert_snapshot!(
            "env__c_existing_directory_no_space",
            cfg.highlight("env -Cmydir ls")?
        );
        assert_snapshot!(
            "env__c_missing_directory_no_space",
            cfg.highlight("env -Cfoobar ls")?
        );
        assert_snapshot!("env__i_u", cfg.highlight("env -i -u _ env")?);
        assert_snapshot!("env__i_unset", cfg.highlight("env -i --unset=_ env")?);
        assert_snapshot!("env__iu", cfg.highlight("env -iu _ env")?);
        assert_snapshot!(
            "env__p_existing_directory",
            cfg.highlight("env -P mydir ls")?
        );
        assert_snapshot!(
            "env__p_missing_directory",
            cfg.highlight("env -P foobar ls")?
        );
        assert_snapshot!(
            "env__s_c_existing_directory",
            cfg.highlight("env -S -C mydir ls")?
        );
        assert_snapshot!(
            "env__s_c_missing_directory",
            cfg.highlight("env -S -C foobar ls")?
        );
        assert_snapshot!(
            "env__s_c_existing_directory_no_space",
            cfg.highlight("env -S -Cmydir ls")?
        );
        assert_snapshot!(
            "env__s_p_existing_directory",
            cfg.highlight("env -S -P mydir ls")?
        );
        assert_snapshot!(
            "env__s_p_missing_directory",
            cfg.highlight("env -S -P foobar ls")?
        );
        assert_snapshot!(
            "env__s_p_existing_directory_no_space",
            cfg.highlight("env -S -Pmydir ls")?
        );
        assert_snapshot!(
            "env__s_single_quoted_c",
            cfg.highlight("env -S '-C target' ls")?
        );
        assert_snapshot!(
            "env__s_single_quoted_p",
            cfg.highlight("env -S '-P mydir' ls")?
        );
        assert_snapshot!("env__u", cfg.highlight("env -u _ env")?);
        assert_snapshot!("env__u_no_space", cfg.highlight("env -u_ env")?);
        assert_snapshot!("env__i_var", cfg.highlight("env -i bar=foo env")?);
        assert_snapshot!(
            "env__i_var_end_of_options",
            cfg.highlight("env -i -- bar=foo env")?
        );
        assert_snapshot!("env__unset", cfg.highlight("env --unset _ env")?);
        assert_snapshot!("env__chdir", cfg.highlight("env --chdir mydir env")?);
        assert_snapshot!(
            "env__split_string",
            cfg.highlight(r#"env --split-string "-C target" env"#)?
        );

        Ok(())
    }

    #[test]
    fn nice() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("nice__simple", cfg.highlight("nice ls")?);
        assert_snapshot!(
            "nice__version_help",
            cfg.highlight("nice --version && nice --help")?
        );
        assert_snapshot!("nice__n", cfg.highlight("nice -n 5 date")?);
        assert_snapshot!("nice__n_no_space", cfg.highlight("nice -n5 date")?);
        assert_snapshot!("nice__twice", cfg.highlight("nice -n 16 nice -n -35 date")?);
        assert_snapshot!("nice__end_of_options", cfg.highlight("nice -n 5 -- date")?);
        assert_snapshot!(
            "nice__adjustment_equals",
            cfg.highlight("nice --adjustment=5 date")?
        );
        assert_snapshot!(
            "nice__adjustment",
            cfg.highlight("nice --adjustment 5 date")?
        );

        Ok(())
    }

    #[test]
    fn nohup() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("nohup__simple", cfg.highlight("nohup ls")?);
        assert_snapshot!(
            "nohup__version_help",
            cfg.highlight("nohup --version && nohup --help")?
        );
        assert_snapshot!("nohup__end_of_options", cfg.highlight("nohup -- ls")?);

        Ok(())
    }

    #[test]
    fn sudo() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("sudo__simple", cfg.highlight("sudo ls")?);
        assert_snapshot!("sudo__n", cfg.highlight("sudo -n ls")?);
        assert_snapshot!(
            "sudo__n_u_end_of_options",
            cfg.highlight("sudo -n -u root -- ls")?
        );
        assert_snapshot!(
            "sudo__ng_end_of_options",
            cfg.highlight("sudo -ng wheel -- ls")?
        );
        assert_snapshot!(
            "sudo__version_help",
            cfg.highlight("sudo --version && sudo --help")?
        );
        assert_snapshot!("sudo__user", cfg.highlight("sudo --user=root ls")?);

        cfg.create_dir("mydir")?;

        assert_snapshot!("sudo__chdir", cfg.highlight("sudo --chdir mydir ls")?);
        assert_snapshot!("sudo__h_host", cfg.highlight("sudo -h localhost -l")?);
        assert_snapshot!("sudo__h_i", cfg.highlight("sudo -h -i ls")?);
        assert_snapshot!("sudo__h_help", cfg.highlight("sudo -h && ls")?);

        Ok(())
    }

    #[test]
    fn sudoedit() -> Result<()> {
        let cfg = test_cfg()?;

        cfg.touch_file("file1")?;
        cfg.touch_file("file2")?;

        assert_snapshot!("sudoedit__sudo_e", cfg.highlight("sudo -e file1 file2")?);
        assert_snapshot!(
            "sudoedit__sudo_edit",
            cfg.highlight("sudo --edit file1 file2")?
        );
        assert_snapshot!(
            "sudoedit__sudo_i_e",
            cfg.highlight("sudo -i -e -- file1 file2")?
        );
        assert_snapshot!(
            "sudoedit__sudo_ie",
            cfg.highlight("sudo -ie -- file1 file2")?
        );
        assert_snapshot!(
            "sudoedit__u_g",
            cfg.highlight("sudoedit -u user -g wheel file1 file2")?
        );

        Ok(())
    }

    #[test]
    fn history_expansions() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!("history_expansions__last_command", cfg.highlight("!!")?);
        assert_snapshot!(
            "history_expansions__ls_last_command",
            cfg.highlight("ls !!")?
        );
        assert_snapshot!(
            "history_expansions__ls_then_last_command",
            cfg.highlight("ls; !!")?
        );
        assert_snapshot!(
            "history_expansions__echo_last_command",
            cfg.highlight(r#"echo !! "!!""#)?
        );
        assert_snapshot!(
            "history_expansions__back_twenty_foobar",
            cfg.highlight("!-20 foobar")?
        );
        assert_snapshot!("history_expansions__fourth_echo", cfg.highlight("!4echo")?);
        assert_snapshot!(
            "history_expansions__vi_first_word",
            cfg.highlight("vi !!:0")?
        );
        assert_snapshot!(
            "history_expansions__vi_twentieth_word_bak",
            cfg.highlight("vi !!:20.bak")?
        );
        assert_snapshot!(
            "history_expansions__command_last_word_with_parameters",
            cfg.highlight("command !!:$ next parameter")?
        );
        assert_snapshot!(
            "history_expansions__ls_last_word",
            cfg.highlight("ls -l !!:$")?
        );
        assert_snapshot!(
            "history_expansions__most_recent_search",
            cfg.highlight("!% stop")?
        );
        assert_snapshot!(
            "history_expansions__backward_search",
            cfg.highlight("!zsh-patina")?
        );
        assert_snapshot!(
            "history_expansions__backward_search_delimited",
            cfg.highlight(r#"echo "!?cbr?-i""#)?
        );

        Ok(())
    }

    #[test]
    fn history_expansions_disabled() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!(
            "history_expansions_disabled__last_command",
            cfg.highlight_with_request(
                "ls !!",
                HighlightingRequest::default()
                    .with_history_expansions(false)
                    .with_pwd(cfg.pwd.as_str()),
            )?
        );

        Ok(())
    }

    #[test]
    fn percent_jobs_are_still_job_expansions() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!(
            "percent_jobs_are_still_job_expansions__fg",
            cfg.highlight("fg %")?
        );
        assert_snapshot!(
            "percent_jobs_are_still_job_expansions__fg1",
            cfg.highlight("fg %1")?
        );

        Ok(())
    }

    #[test]
    fn percent_formats_are_not_job_expansions() -> Result<()> {
        let cfg = test_cfg()?;

        assert_snapshot!(
            "percent_formats_are_not_job_expansions__date",
            cfg.highlight("date +%s")?
        );
        assert_snapshot!(
            "percent_formats_are_not_job_expansions__git_log",
            cfg.highlight("git log --pretty=%aD")?
        );

        Ok(())
    }

    /// see https://github.com/michel-kraemer/zsh-patina/issues/45
    #[test]
    fn case_with_heredoc() -> Result<()> {
        let cmd = r#"
            case "$a" in
                *) cat
            esac <<'EOF'
            A
            B
            C
            EOF"#;

        let cfg = test_cfg()?;
        assert_snapshot!(cfg.highlight(cmd)?);

        Ok(())
    }

    #[test]
    fn regex_snapshots() -> Result<()> {
        let mut cc = RegexConfig::new(r"foobar");
        cc.capture0.base_scope = Some("meta.regexp.shell".to_string());

        let mut config = test_config();
        let mut c = cc.clone();
        c.pattern = r"^rm\s+-(rf|fr)".to_string();
        config.regex.push(c);
        let cfg = test_cfg_with(config)?;
        cfg.create_dir("directory")?;
        assert_snapshot!("regex__rm_rf", cfg.highlight("rm -rf directory")?);

        // make sure a single command can be overridden
        let mut config = test_config();
        let mut c = cc.clone();
        c.pattern = r"\brm\b".to_string();
        config.regex.push(c.clone());
        let cfg = test_cfg_with(config)?;
        cfg.create_dir("directory")?;
        assert_snapshot!(
            "regex__override_command",
            cfg.highlight("rm directory &&rm directory")?
        );

        // make sure another span can be partly overridden
        let mut config = test_config();
        let mut c = cc.clone();
        c.pattern = r"rect".to_string();
        config.regex.push(c.clone());
        let cfg = test_cfg_with(config)?;
        cfg.create_dir("directory")?;
        assert_snapshot!(
            "regex__override_parts_of_directory",
            cfg.highlight("ls directory")?
        );

        // if two regexes match the same range, the last one should win
        let mut config = test_config();
        let mut c = cc.clone();
        c.pattern = r"patina".to_string();
        c.capture0.base_scope = Some("string.quoted.double.shell".to_string());
        config.regex.push(c);
        let mut d = cc.clone();
        d.capture0.base_scope = Some("string.quoted.single.shell".to_string());
        d.pattern = r"p..ina".to_string();
        config.regex.push(d);
        let cfg = test_cfg_with(config)?;
        assert_snapshot!("regex__same_range_first_wins", cfg.highlight("zsh-patina")?);

        // test overlapping ranges
        let mut config = test_config();
        let mut c = cc.clone();
        c.pattern = r"zsh-patina".to_string();
        c.capture0.base_scope = Some("string.quoted.double.shell".to_string());
        config.regex.push(c);
        let mut d = cc.clone();
        d.capture0.base_scope = Some("string.quoted.single.shell".to_string());
        d.pattern = r"patina".to_string();
        config.regex.push(d);
        let cfg = test_cfg_with(config)?;
        assert_snapshot!("regex__overlapping_ranges", cfg.highlight("zsh-patina")?);

        // test unicode
        let mut config = test_config();
        let mut c = cc.clone();
        c.pattern = r"foo".to_string();
        config.regex.push(c);
        let cfg = test_cfg_with(config)?;
        assert_snapshot!("regex__unicode", cfg.highlight(r#"echo "🐑 foo""#)?);

        // base_scope does not exist in theme
        let mut config = test_config();
        let mut c = cc.clone();
        c.pattern = r"hello".to_string();
        c.capture0.base_scope = Some("this.is.an.invalid.scope".to_string());
        config.regex.push(c);
        let cfg = test_cfg_with(config)?;
        assert_snapshot!(
            "regex__invalid_base_scope",
            cfg.highlight(r#"echo "hello""#)?
        );

        // capture groups can be styled by index or by name
        let mut config = test_config();
        let mut c = RegexConfig::new(r"([a-z]+):(?P<word>[a-z]+)");
        c.capture0.base_scope = Some("meta.regexp.shell".to_string());
        c.captures.insert(
            RegexCaptureRef::Index(1),
            RegexCaptureConfig {
                base_scope: Some("string.quoted.single.shell".to_string()),
                foreground: None,
                background: None,
                bold: None,
                underline: None,
            },
        );
        c.captures.insert(
            RegexCaptureRef::GroupName("word".to_string()),
            RegexCaptureConfig {
                base_scope: Some("string.quoted.double.shell".to_string()),
                foreground: None,
                background: None,
                bold: None,
                underline: None,
            },
        );
        config.regex.push(c);
        let cfg = test_cfg_with(config)?;
        assert_snapshot!(
            "regex__capture_groups_by_index_and_name",
            cfg.highlight("foo:bar")?
        );

        // capture group 0 overrides the style for the whole match
        let mut config = test_config();
        let mut c = RegexConfig::new(r"hello");
        c.capture0.base_scope = Some("string.quoted.single.shell".to_string());
        c.captures.insert(
            RegexCaptureRef::Index(0),
            RegexCaptureConfig {
                base_scope: Some("string.quoted.double.shell".to_string()),
                foreground: None,
                background: None,
                bold: None,
                underline: None,
            },
        );
        config.regex.push(c);
        let cfg = test_cfg_with(config)?;
        assert_snapshot!(
            "regex__capture_group_0_overrides_base_scope",
            cfg.highlight("echo hello")?
        );

        // nested capture groups override their parent capture in order
        let mut config = test_config();
        let mut c = RegexConfig::new(r"(?P<outer>foo(?P<inner>bar)baz)far");
        c.capture0.base_scope = Some("meta.regexp.shell".to_string());
        c.captures.insert(
            RegexCaptureRef::GroupName("outer".to_string()),
            RegexCaptureConfig {
                base_scope: Some("string.quoted.single.shell".to_string()),
                foreground: None,
                background: None,
                bold: None,
                underline: None,
            },
        );
        c.captures.insert(
            RegexCaptureRef::GroupName("inner".to_string()),
            RegexCaptureConfig {
                base_scope: Some("string.quoted.double.shell".to_string()),
                foreground: None,
                background: None,
                bold: None,
                underline: None,
            },
        );
        config.regex.push(c);
        let cfg = test_cfg_with(config)?;
        assert_snapshot!(
            "regex__nested_capture_groups",
            cfg.highlight("echo foobarbazfar")?
        );

        // captures with no styling do not affect the whole match
        let mut config = test_config();
        let mut c = RegexConfig::new(r"(hello)");
        c.capture0.base_scope = Some("meta.regexp.shell".to_string());
        c.captures.insert(
            RegexCaptureRef::Index(1),
            RegexCaptureConfig {
                base_scope: None,
                foreground: None,
                background: None,
                bold: None,
                underline: None,
            },
        );
        config.regex.push(c);
        let cfg = test_cfg_with(config)?;
        assert_snapshot!(
            "regex__unstyled_capture_group_ignored",
            cfg.highlight("echo hello")?
        );

        // empty matches do not produce spans
        let mut config = test_config();
        let mut c = RegexConfig::new(r"a*");
        c.capture0.base_scope = Some("meta.regexp.shell".to_string());
        config.regex.push(c);
        let cfg = test_cfg_with(config)?;
        assert_snapshot!("regex__empty_match_ignored", cfg.highlight("echo hello")?);

        Ok(())
    }

    #[test]
    fn regex_styles() -> Result<()> {
        let cc = RegexConfig::new(r"foobar");

        // a Some(true) value turns a flag on, a Some(false) value turns it off
        let mut config = test_config();
        let mut c = cc.clone();
        c.pattern = r"patina".to_string();
        c.capture0.foreground = Some(Color::Red);
        c.capture0.bold = Some(true);
        config.regex.push(c);
        let mut d = cc.clone();
        d.pattern = r"p..ina".to_string();
        d.capture0.bold = Some(false);
        d.capture0.underline = Some(true);
        config.regex.push(d);
        let cfg = test_cfg_with(config)?;
        let result = cfg.highlight("zsh-patina")?;
        let expected: Vec<Span> = vec![
            Span {
                start: 0,
                end: 4,
                style: SpanStyle::Dynamic(DynamicStyle::Callable {
                    parsed_callable: "zsh-patina".to_string(),
                    autocd_style: None,
                }),
            },
            Span {
                start: 4,
                end: 10,
                style: SpanStyle::Static(StaticStyle {
                    foreground_color: Some("red".to_string()),
                    background_color: None,
                    bold: Some(false),
                    underline: Some(true),
                }),
            },
        ];
        assert_eq!(expected, result.spans);

        Ok(())
    }

    fn static_span_with(
        start: usize,
        end: usize,
        fg: Option<&str>,
        bg: Option<&str>,
        bold: Option<bool>,
        underline: Option<bool>,
    ) -> Span {
        Span {
            start,
            end,
            style: SpanStyle::Static(StaticStyle {
                foreground_color: fg.map(String::from),
                background_color: bg.map(String::from),
                bold,
                underline,
            }),
        }
    }

    #[test]
    fn flatten_spans_mixes_in_input_order_and_coalesces() {
        let spans = vec![
            static_span_with(2, 8, Some("yellow"), None, Some(true), None),
            static_span_with(2, 8, Some("red"), None, None, None),
            static_span_with(0, 5, Some("blue"), Some("white"), None, None),
            static_span_with(3, 6, None, None, Some(false), None),
            static_span_with(5, 5, Some("ignored"), None, None, None),
            static_span_with(8, 9, Some("red"), None, Some(true), None),
            static_span_with(11, 13, Some("red"), None, Some(true), None),
            static_span_with(11, 12, Some("yellow"), None, Some(true), None),
        ];
        assert_eq!(
            flatten_spans(spans),
            vec![
                static_span_with(0, 2, Some("blue"), Some("white"), None, None),
                static_span_with(2, 3, Some("blue"), Some("white"), Some(true), None),
                static_span_with(3, 5, Some("blue"), Some("white"), Some(false), None),
                static_span_with(5, 6, Some("red"), None, Some(false), None),
                static_span_with(6, 9, Some("red"), None, Some(true), None),
                static_span_with(11, 12, Some("yellow"), None, Some(true), None),
                static_span_with(12, 13, Some("red"), None, Some(true), None),
            ]
        );
        assert!(flatten_spans(vec![]).is_empty());
        assert!(flatten_spans(vec![static_span_with(2, 2, None, None, None, None)]).is_empty());
    }

    /// Both base and mixins are empty
    #[test]
    fn mix_spans_empty() {
        assert_eq!(mix_spans(vec![], vec![]), vec![]);
    }

    /// No mixins: base spans are returned as-is
    #[test]
    fn mix_spans_no_mixins() {
        let base = vec![static_span_with(0, 5, Some("red"), None, None, None)];
        assert_eq!(mix_spans(base.clone(), vec![]), base);
    }

    /// A mixin that doesn't overlap any base span is still kept
    #[test]
    fn mix_spans_non_overlapping_mixin_kept() {
        let base = vec![static_span_with(0, 3, Some("red"), None, None, None)];
        let mixins = vec![static_span_with(5, 8, Some("blue"), None, None, None)];
        assert_eq!(
            mix_spans(base, mixins),
            vec![
                static_span_with(0, 3, Some("red"), None, None, None),
                static_span_with(5, 8, Some("blue"), None, None, None),
            ]
        );
    }

    /// A mixin that fully covers a base span: the entire base is overridden
    #[test]
    fn mix_spans_mixin_fully_covers_base() {
        let base = vec![static_span_with(2, 6, Some("red"), None, None, None)];
        let mixins = vec![static_span_with(2, 6, Some("blue"), None, Some(true), None)];
        assert_eq!(
            mix_spans(base, mixins),
            vec![static_span_with(2, 6, Some("blue"), None, Some(true), None)]
        );
    }

    /// A mixin that partially overlaps the start of a base span
    #[test]
    fn mix_spans_mixin_overlaps_start() {
        let base = vec![static_span_with(2, 8, Some("red"), None, None, None)];
        let mixins = vec![static_span_with(0, 4, Some("blue"), None, None, None)];
        assert_eq!(
            mix_spans(base, mixins),
            vec![
                // mixin before base + intersection merged (same style)
                static_span_with(0, 4, Some("blue"), None, None, None),
                // remainder of base (4..8)
                static_span_with(4, 8, Some("red"), None, None, None),
            ]
        );
    }

    /// A mixin that partially overlaps the end of a base span
    #[test]
    fn mix_spans_mixin_overlaps_end() {
        let base = vec![static_span_with(0, 5, Some("red"), None, None, None)];
        let mixins = vec![static_span_with(3, 8, Some("blue"), None, None, None)];
        assert_eq!(
            mix_spans(base, mixins),
            vec![
                // base before overlap (0..3)
                static_span_with(0, 3, Some("red"), None, None, None),
                // intersection + mixin after base merged (same style)
                static_span_with(3, 8, Some("blue"), None, None, None),
            ]
        );
    }

    /// A mixin fully contained within a base span splits it into three parts
    #[test]
    fn mix_spans_mixin_inside_base() {
        let base = vec![static_span_with(
            0,
            10,
            Some("red"),
            Some("white"),
            None,
            None,
        )];
        let mixins = vec![static_span_with(
            3,
            7,
            None,
            Some("black"),
            Some(true),
            None,
        )];
        assert_eq!(
            mix_spans(base, mixins),
            vec![
                // base before overlap
                static_span_with(0, 3, Some("red"), Some("white"), None, None),
                // intersection: mixin bg overrides, mixin bold overrides, base fg kept (mixin fg is None)
                static_span_with(3, 7, Some("red"), Some("black"), Some(true), None),
                // base after overlap
                static_span_with(7, 10, Some("red"), Some("white"), None, None),
            ]
        );
    }

    /// Multiple mixins overlapping a single base span
    #[test]
    fn mix_spans_multiple_mixins_one_base() {
        let base = vec![static_span_with(0, 10, Some("red"), None, None, None)];
        let mixins = vec![
            static_span_with(1, 3, Some("green"), None, None, None),
            static_span_with(5, 7, Some("blue"), None, None, None),
        ];
        assert_eq!(
            mix_spans(base, mixins),
            vec![
                static_span_with(0, 1, Some("red"), None, None, None),
                static_span_with(1, 3, Some("green"), None, None, None),
                static_span_with(3, 5, Some("red"), None, None, None),
                static_span_with(5, 7, Some("blue"), None, None, None),
                static_span_with(7, 10, Some("red"), None, None, None),
            ]
        );
    }

    /// Mixin with None fg preserves base fg; mixin with Some bg overrides
    #[test]
    fn mix_spans_style_merge_none_preserved() {
        let base = vec![static_span_with(
            0,
            4,
            Some("red"),
            Some("white"),
            Some(true),
            None,
        )];
        let mixins = vec![static_span_with(
            0,
            4,
            None,
            Some("black"),
            None,
            Some(true),
        )];
        assert_eq!(
            mix_spans(base, mixins),
            vec![static_span_with(
                0,
                4,
                Some("red"),
                Some("black"),
                Some(true),
                Some(true)
            ),]
        );
    }

    /// Explicit false values in the mixin disable attributes from the base style
    #[test]
    fn mix_spans_style_merge_false_overrides_true() {
        let base = vec![static_span_with(0, 4, None, None, Some(true), Some(true))];
        let mixins = vec![static_span_with(0, 4, None, None, Some(false), Some(false))];
        assert_eq!(
            mix_spans(base, mixins),
            vec![static_span_with(0, 4, None, None, Some(false), Some(false))]
        );
    }

    /// Non-overlapping mixin between two base spans is kept in order
    #[test]
    fn mix_spans_mixin_between_bases() {
        let base = vec![
            static_span_with(0, 3, Some("red"), None, None, None),
            static_span_with(7, 10, Some("green"), None, None, None),
        ];
        let mixins = vec![static_span_with(4, 6, Some("blue"), None, None, None)];
        assert_eq!(
            mix_spans(base, mixins),
            vec![
                static_span_with(0, 3, Some("red"), None, None, None),
                static_span_with(4, 6, Some("blue"), None, None, None),
                static_span_with(7, 10, Some("green"), None, None, None),
            ]
        );
    }

    /// A single mixin spanning across two base spans
    #[test]
    fn mix_spans_mixin_spans_two_bases() {
        let base = vec![
            static_span_with(0, 4, Some("red"), None, None, None),
            static_span_with(6, 10, Some("green"), None, None, None),
        ];
        let mixins = vec![static_span_with(2, 8, Some("blue"), None, None, None)];
        assert_eq!(
            mix_spans(base, mixins),
            vec![
                // base[0] before overlap
                static_span_with(0, 2, Some("red"), None, None, None),
                // base[0] ∩ mixin + gap + base[1] ∩ mixin merged (same style)
                static_span_with(2, 8, Some("blue"), None, None, None),
                // base[1] after overlap
                static_span_with(8, 10, Some("green"), None, None, None),
            ]
        );
    }

    /// No base spans: all mixins are kept
    #[test]
    fn mix_spans_no_base() {
        let mixins = vec![
            static_span_with(0, 3, Some("blue"), None, None, None),
            static_span_with(5, 8, Some("green"), None, None, None),
        ];
        assert_eq!(mix_spans(vec![], mixins.clone()), mixins,);
    }
}
