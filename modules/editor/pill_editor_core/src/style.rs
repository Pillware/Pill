//! The editor's egui look: one `Theme` built in code, and the palette the
//! shell reads.
//!
//! # Responsibilities
//!
//! - [`default_theme`]: the editor's look as theme tokens, built in code.
//! - [`ThemeLayer`] and [`UserThemeSelection`]: where a theme layer comes
//!   from - the code default, the user's file, the project's - and the merge
//!   that applies them in order.
//! - [`apply_theme`] and [`apply_current_theme`]: the one entry point that
//!   installs a theme, and the re-install a pop-out window or the no-shell
//!   fallback needs.
//! - [`palette`] and the role accessors ([`text`], [`panel`], [`accent`], ...):
//!   the colours the shell needs beyond egui's own visuals.
//! - [`editor_tokens`], [`editor_metrics`] and [`icon_metrics`]: the theme's
//!   `editor` section, which the widgets and the shell's dock style read.
//! - [`draw_in_field_style`], [`draw_in_check_box_style`],
//!   [`draw_in_menu_row_style`] and [`apply_editor_menu_style`]: the look of
//!   each kind of control egui draws through one shared set of widget states,
//!   written over a `Ui`'s style for the controls of that kind.
//!
//! # Design
//!
//! Styling is egui `Style`/`Visuals` data, never CSS: the shell asks for a role
//! and holds no colour value of its own. Once the record is seeded,
//! [`apply_theme`] is the only code that writes it. The record lives in this
//! crate - a shared dylib that never reloads - so a shell reload leaves it
//! untouched, and the reloaded shell reads the same roles. Everything the
//! record holds is an owned copy - tokens, layer paths, font bytes - so nothing
//! a module image owns outlives it.

// Standard library
use std::sync::{Arc, OnceLock, RwLock};

// External crates
use egui::{Color32, Context};
use pill_core::telemetry::telemetry_target;
use pill_engine::RunMode;
use pill_ui_theme::editor_tokens::{
    CheckBoxStyle, EditorMetrics, FieldStyle, IconMetrics, MenuRowStyle,
};
use pill_ui_theme::{
    EditorTokens, Rgba, Shadow as TokenShadow, Stroke as TokenStroke, Theme, WidgetStates,
    WidgetStyle,
};

// Current crate
use crate::kit;
use crate::preview::PreviewState;

// =============================================================================
// Constants
// =============================================================================

/// The UI font's bytes: Inter, vendored under `assets/` with its OFL text.
const BODY_FONT_BYTES: &[u8] = include_bytes!("../assets/Inter-Variable.ttf");
/// The code font's bytes: JetBrains Mono, vendored under `assets/` with its
/// OFL text.
const MONOSPACE_FONT_BYTES: &[u8] = include_bytes!("../assets/JetBrainsMono-Variable.ttf");
/// The names the fonts are registered under in egui.
const BODY_FONT_KEY: &str = "editor.body";
const MONOSPACE_FONT_KEY: &str = "editor.monospace";
/// The semibold face: the body font's bytes drawn at [`SEMIBOLD_WEIGHT`].
const SEMIBOLD_FONT_KEY: &str = "editor.semibold";
/// The `wght` axis value the semibold face draws Inter's variable font at.
const SEMIBOLD_WEIGHT: f32 = 600.0;

// =============================================================================
// The recorded palette
// =============================================================================

/// The editor's colour roles as egui colours, copied from the last installed
/// theme.
///
/// The shell reads them through the role accessors below and never names the
/// theme's own `Rgba` values, so changing the theme gives every call site a new
/// colour at once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// The window frame and tab-strip background.
    pub frame: Color32,
    /// A panel's and tab body's background.
    pub panel: Color32,
    /// The line along the caption strip's bottom edge while a session runs.
    pub caption_accent: Color32,
    /// A raised surface: menus, hovered rows, tooltips.
    pub panel_raised: Color32,
    /// A flat control's fill on a panel.
    pub control: Color32,
    /// Inputs and wells.
    pub well: Color32,
    /// Borders and separators.
    pub line: Color32,
    /// Normal text.
    pub text: Color32,
    /// Emphasized text: active tab titles, hovered labels.
    pub text_strong: Color32,
    /// Muted text: inactive tab titles, secondary labels.
    pub text_muted: Color32,
    /// The accent: the active tab's underline and other highlighted marks.
    pub accent: Color32,
    /// A brighter accent: the link colour and the face of an accented control
    /// while it is hovered or held.
    pub accent_hot: Color32,
    /// Success and running states.
    pub success: Color32,
    /// Warnings.
    pub warning: Color32,
    /// Errors and destructive actions.
    pub danger: Color32,
    /// A selected row's tint.
    pub selection: Color32,
    /// A selected row's left bar.
    pub selection_bar: Color32,
    /// A floating panel's fill over the scene.
    pub overlay: Color32,
    /// A floating panel's border.
    pub overlay_border: Color32,
    /// The ink a drop shadow is cast in.
    pub shadow: Color32,
    /// A log line at `info`.
    pub log_info: Color32,
    /// A log line at `debug`.
    pub log_debug: Color32,
    /// A log line at `trace`.
    pub log_trace: Color32,
    /// A log line at `warn`.
    pub log_warn: Color32,
    /// A log line at `error`.
    pub log_error: Color32,
    /// A log line's target.
    pub log_target: Color32,
    /// A log line's dimmed parts: its timestamp, its separator and its field
    /// names.
    pub log_dim: Color32,
    /// The background of every other console row.
    pub log_stripe: Color32,
}

impl Palette {
    /// The roles of `theme`.
    fn from_theme(theme: &Theme) -> Self {
        let palette = &theme.palette;
        Self {
            frame: to_egui_color(palette.frame),
            panel: to_egui_color(palette.panel),
            caption_accent: to_egui_color(palette.caption_accent),
            panel_raised: to_egui_color(palette.panel_raised),
            control: to_egui_color(palette.control),
            well: to_egui_color(palette.well),
            line: to_egui_color(palette.line),
            text: to_egui_color(palette.text),
            text_strong: to_egui_color(palette.text_strong),
            text_muted: to_egui_color(palette.text_muted),
            accent: to_egui_color(palette.accent),
            accent_hot: to_egui_color(palette.accent_hot),
            success: to_egui_color(palette.success),
            warning: to_egui_color(palette.warning),
            danger: to_egui_color(palette.danger),
            selection: to_egui_color(palette.selection),
            selection_bar: to_egui_color(palette.selection_bar),
            overlay: to_egui_color(palette.overlay),
            overlay_border: to_egui_color(palette.overlay_border),
            shadow: to_egui_color(theme.shape.window_shadow.color),
            log_info: to_egui_color(palette.log_info),
            log_debug: to_egui_color(palette.log_debug),
            log_trace: to_egui_color(palette.log_trace),
            log_warn: to_egui_color(palette.log_warn),
            log_error: to_egui_color(palette.log_error),
            log_target: to_egui_color(palette.log_target),
            log_dim: to_egui_color(palette.log_dim),
            log_stripe: to_egui_color(palette.log_stripe),
        }
    }
}

/// The theme the editor last resolved, with the palette it records.
struct ResolvedTheme {
    /// The tokens every context paints with.
    theme: Theme,
    /// [`ResolvedTheme::theme`] as egui colours.
    palette: Palette,
    /// The editor section's colour roles as egui colours.
    editor_colors: EditorColors,
    /// The layers [`ResolvedTheme::theme`] was merged from, in apply order.
    layers: Vec<ThemeLayerSource>,
    /// The font bytes the layers resolved.
    theme_fonts: kit::style::ThemeFonts,
    /// The executable's layer generation. When it changes, there is a new
    /// theme to install.
    generation: u64,
    /// How many context installs have run. The log line's `contexts` field
    /// carries it.
    context_install_count: u64,
    /// Whether a theme has ever been installed, so the first one logs.
    has_installed_theme: bool,
}

/// The one record every accessor reads.
static RESOLVED_THEME: OnceLock<RwLock<ResolvedTheme>> = OnceLock::new();

/// The record, seeded with the code default so a read before the first install
/// still answers.
fn resolved_theme() -> &'static RwLock<ResolvedTheme> {
    RESOLVED_THEME.get_or_init(|| {
        let theme = default_theme();
        let palette = Palette::from_theme(&theme);
        let editor_colors = EditorColors::from_theme(&theme);
        RwLock::new(ResolvedTheme {
            theme,
            palette,
            editor_colors,
            layers: vec![ThemeLayerSource::code_default()],
            theme_fonts: kit::style::ThemeFonts::default(),
            generation: 1,
            context_install_count: 0,
            has_installed_theme: false,
        })
    })
}

/// Reads the record and recovers the data even if another thread panicked
/// while holding the write lock.
fn read_resolved_theme<T>(read: impl FnOnce(&ResolvedTheme) -> T) -> T {
    let record = resolved_theme()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    read(&record)
}

/// The palette the last installed theme recorded.
pub fn palette() -> Palette {
    read_resolved_theme(|resolved| resolved.palette)
}

/// The palette a theme records, without installing it.
///
/// The executable's window frame follows the theme before any context has
/// installed it, so it reads the colours from the theme it just resolved.
pub fn build_theme_palette(theme: &Theme) -> Palette {
    Palette::from_theme(theme)
}

/// The theme the editor last installed.
pub fn current_theme() -> Theme {
    read_resolved_theme(|resolved| resolved.theme.clone())
}

/// The generation of the theme the editor last installed: the number the
/// executable gave that theme when it resolved it.
pub fn current_theme_generation() -> u64 {
    read_resolved_theme(|resolved| resolved.generation)
}

/// The layers the installed theme was merged from.
pub fn current_layers() -> Vec<ThemeLayerSource> {
    read_resolved_theme(|resolved| resolved.layers.clone())
}

/// The size in points of the installed theme's `style_name` text style
/// (`body`, `button`, ...), or `None` when the theme does not define it.
///
/// A text layout that sets its own font sizes reads the theme's size here, so
/// it still follows a theme that changes the size.
pub fn read_text_style_size(style_name: &str) -> Option<f32> {
    read_resolved_theme(|resolved| {
        resolved
            .theme
            .text_styles
            .get(style_name)
            .map(|text_style| text_style.size)
    })
}

/// The dock tab underline width, in points, from the theme's
/// `shape.tab_underline_width`.
pub fn tab_underline_width() -> f32 {
    read_resolved_theme(|resolved| resolved.theme.shape.tab_underline_width)
}

/// The window frame and tab-strip background.
pub fn frame() -> Color32 {
    palette().frame
}

/// A panel's and tab body's background.
pub fn panel() -> Color32 {
    palette().panel
}

/// The colour of the line along the caption strip's bottom edge.
pub fn caption_accent() -> Color32 {
    palette().caption_accent
}

/// A raised surface: menus, hovered rows, tooltips.
pub fn panel_raised() -> Color32 {
    palette().panel_raised
}

/// A flat control's fill on a panel.
pub fn control() -> Color32 {
    palette().control
}

/// Inputs and wells.
pub fn well() -> Color32 {
    palette().well
}

/// Borders and separators.
pub fn line() -> Color32 {
    palette().line
}

/// Normal text.
pub fn text() -> Color32 {
    palette().text
}

/// Emphasized text.
pub fn text_strong() -> Color32 {
    palette().text_strong
}

/// Muted text.
pub fn text_muted() -> Color32 {
    palette().text_muted
}

/// The accent colour: the active tab's underline and other highlights.
pub fn accent() -> Color32 {
    palette().accent
}

/// A brighter accent, used for links and for the face of an accented control
/// while it is hovered or held.
pub fn accent_hot() -> Color32 {
    palette().accent_hot
}

/// Success and running states.
pub fn success() -> Color32 {
    palette().success
}

/// Warnings.
pub fn warning() -> Color32 {
    palette().warning
}

/// Errors and destructive actions.
pub fn danger() -> Color32 {
    palette().danger
}

/// A selected row's tint.
pub fn selection() -> Color32 {
    palette().selection
}

/// A selected row's left bar.
pub fn selection_bar() -> Color32 {
    palette().selection_bar
}

/// A floating panel's fill over the scene.
pub fn overlay() -> Color32 {
    palette().overlay
}

/// A floating panel's border.
pub fn overlay_border() -> Color32 {
    palette().overlay_border
}

/// The colour a drop shadow is drawn in: the theme's window-shadow colour. A
/// mark floating over the scene then casts the same shadow as every other
/// floating surface.
pub fn shadow() -> Color32 {
    palette().shadow
}

/// A log line at `info`.
pub fn log_info() -> Color32 {
    palette().log_info
}

/// A log line at `debug`.
pub fn log_debug() -> Color32 {
    palette().log_debug
}

/// A log line at `trace`.
pub fn log_trace() -> Color32 {
    palette().log_trace
}

/// A log line at `warn`.
pub fn log_warn() -> Color32 {
    palette().log_warn
}

/// A log line at `error`.
pub fn log_error() -> Color32 {
    palette().log_error
}

/// A log line's target.
pub fn log_target() -> Color32 {
    palette().log_target
}

/// A log line's dimmed parts: its timestamp, its separator and its field
/// names.
pub fn log_dim() -> Color32 {
    palette().log_dim
}

/// The background of every other console row.
pub fn log_stripe() -> Color32 {
    palette().log_stripe
}

// =============================================================================
// The editor section
// =============================================================================

/// Declares [`EditorColors`], its copy from a theme and one accessor per role,
/// from one list of the editor palette's roles.
macro_rules! editor_color_roles {
    ($( $(#[doc = $role_doc:literal])* $role:ident, )*) => {
        /// The editor section's colour roles as egui colours, copied from the
        /// last installed theme the way [`Palette`] copies the shared roles.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct EditorColors {
            $( $(#[doc = $role_doc])* pub $role: Color32, )*
        }

        impl EditorColors {
            /// The editor roles of `theme`.
            fn from_theme(theme: &Theme) -> Self {
                let palette = &theme.editor.palette;
                Self {
                    $( $role: to_egui_color(palette.$role), )*
                }
            }
        }

        $(
            $(#[doc = $role_doc])*
            ///
            /// Read from the last installed theme's editor section.
            pub fn $role() -> Color32 {
                editor_colors().$role
            }
        )*
    };
}

editor_color_roles! {
    /// A field's fill under the pointer.
    well_hover,
    /// A field's border under the pointer, and the selected tree guide.
    line_hover,
    /// A check box's border under the pointer, and a tree caret.
    line_strong,
    /// The border of a field being edited, dragged or focused.
    field_border_active,
    /// A disabled icon.
    icon_disabled,
    /// A button or toggle under the pointer.
    control_hover,
    /// A disabled button's fill.
    control_disabled,
    /// A switch's track while it is on.
    switch_on,
    /// A switch's track while it is on, under the pointer.
    switch_on_hover,
    /// A toggle while it is on, under the pointer.
    selection_hover,
    /// The X axis tab while its value is dragged.
    axis_x,
    /// The X axis letter.
    axis_x_text,
    /// The fill behind the X axis letter.
    axis_x_fill,
    /// The Y axis tab while its value is dragged.
    axis_y,
    /// The Y axis letter.
    axis_y_text,
    /// The fill behind the Y axis letter.
    axis_y_fill,
    /// The Z axis tab while its value is dragged.
    axis_z,
    /// The Z axis letter, and the play tag's text.
    axis_z_text,
    /// The fill behind the Z axis letter.
    axis_z_fill,
    /// A warning tag's fill.
    tag_warn_fill,
    /// A neutral tag's fill.
    tag_neutral_fill,
    /// The play tag's fill.
    tag_play_fill,
    /// A viewport toolbar cell under the pointer.
    overlay_hover,
    /// A viewport toolbar chevron cell while its popup is open.
    overlay_open,
    /// The backdrop behind a modal prompt.
    modal_backdrop,
    /// The ring inside a colour swatch.
    swatch_ring,
}

/// The editor section's colour roles the last installed theme recorded.
pub fn editor_colors() -> EditorColors {
    read_resolved_theme(|resolved| resolved.editor_colors)
}

/// The editor section of the last installed theme, by value.
///
/// A widget reads it once per draw call and passes the groups it needs down,
/// so one draw holds no lock and sees one theme throughout.
pub fn editor_tokens() -> EditorTokens {
    read_resolved_theme(|resolved| resolved.theme.editor)
}

/// The measures many editor widgets share, from the last installed theme.
pub fn editor_metrics() -> EditorMetrics {
    read_resolved_theme(|resolved| resolved.theme.editor.metrics)
}

/// The icon size of each role, from the last installed theme.
pub fn icon_metrics() -> IconMetrics {
    read_resolved_theme(|resolved| resolved.theme.editor.icons)
}

// =============================================================================
// The look of each kind of control
// =============================================================================

/// Writes a value field's look over `style`: the widget states egui draws a
/// drag value, a text field and a dropdown's button with, the text field's
/// fill, the colour of selected text and the field's least height.
///
/// egui draws a focused text box's border with the stroke that also colours
/// its selected text. That stroke is left without a width here, and
/// [`draw_field_text_edit`] paints the focused border itself, so the two keep
/// their own colours.
///
/// A button keeps the theme's own widget states; a field is drawn with this
/// look instead, so the two can differ although egui gives them one set of
/// states.
pub fn apply_field_style(style: &mut egui::Style, field: &FieldStyle) {
    let widgets = &mut style.visuals.widgets;
    for (widget_state, fill, border, text) in [
        (&mut widgets.inactive, field.fill, field.border, field.text),
        (
            &mut widgets.hovered,
            field.fill_hover,
            field.border_hover,
            field.text_hover,
        ),
        (
            &mut widgets.active,
            field.fill_active,
            field.border_active,
            field.text_hover,
        ),
        (
            &mut widgets.open,
            field.fill_hover,
            field.border_open,
            field.text_hover,
        ),
    ] {
        widget_state.weak_bg_fill = to_egui_color(fill);
        widget_state.bg_stroke = build_border_stroke(field.border_width, border);
        widget_state.fg_stroke.color = to_egui_color(text);
        widget_state.corner_radius = egui::CornerRadius::same(field.corner_radius);
    }
    style.visuals.text_edit_bg_color = Some(to_egui_color(field.fill));
    style.visuals.selection.stroke = egui::Stroke::new(0.0, to_egui_color(field.text_hover));
    style.spacing.interact_size.y = field.height;
    // The gallery's preview state fixes the look whatever the pointer does:
    // every widget state takes the preview's look, so a stray pointer changes
    // nothing, and the text box's own background follows the preview's fill.
    let preview_state = crate::preview::active_preview_state();
    if let Some(preview_state) = preview_state {
        match preview_state {
            PreviewState::Hovered => {
                widgets.inactive = widgets.hovered;
                widgets.active = widgets.hovered;
                widgets.open = widgets.hovered;
            }
            PreviewState::Active => {
                widgets.inactive = widgets.active;
                widgets.hovered = widgets.active;
                widgets.open = widgets.active;
            }
            PreviewState::Idle => {
                widgets.hovered = widgets.inactive;
                widgets.active = widgets.inactive;
                widgets.open = widgets.inactive;
            }
            PreviewState::Invalid | PreviewState::Refused => {
                let danger_stroke = egui::Stroke::new(field.border_width, danger());
                for widget_state in [
                    &mut widgets.inactive,
                    &mut widgets.hovered,
                    &mut widgets.active,
                    &mut widgets.open,
                ] {
                    widget_state.bg_stroke = danger_stroke;
                }
            }
            _ => {}
        }
    }
    match preview_state {
        Some(PreviewState::Hovered) => {
            style.visuals.text_edit_bg_color = Some(to_egui_color(field.fill_hover));
        }
        Some(PreviewState::Active) => {
            style.visuals.text_edit_bg_color = Some(to_egui_color(field.fill_active));
        }
        _ => {}
    }
}

/// Writes a check box's look over `style`: the box's fill, border and corners
/// per state, the mark's colour and the box's size.
///
/// A ticked box keeps its ticked fill in every state, because egui gives a
/// check box no state of its own for being ticked. Only its border and its
/// mark's colour follow the pointer.
pub fn apply_check_box_style(style: &mut egui::Style, check_box: &CheckBoxStyle, is_checked: bool) {
    let widgets = &mut style.visuals.widgets;
    let [rest_fill, hover_fill, pressed_fill] = if is_checked {
        [check_box.fill_checked; 3]
    } else {
        [check_box.fill, check_box.fill_hover, check_box.fill_active]
    };
    write_widget_state(
        &mut widgets.inactive,
        rest_fill,
        build_border_stroke(check_box.border_width, check_box.border),
        check_box.check,
        check_box.corner_radius,
    );
    write_widget_state(
        &mut widgets.hovered,
        hover_fill,
        build_border_stroke(check_box.border_width, check_box.border_hover),
        check_box.check_hover,
        check_box.corner_radius,
    );
    write_widget_state(
        &mut widgets.active,
        pressed_fill,
        build_border_stroke(check_box.border_width, check_box.border_active),
        check_box.check_hover,
        check_box.corner_radius,
    );
    style.spacing.icon_width = check_box.size;
    style.spacing.icon_width_inner = check_box.check_size;
    // The gallery's preview state fixes the box's look whatever the pointer
    // does, the same way it fixes a field's.
    match crate::preview::active_preview_state() {
        Some(PreviewState::Hovered) => {
            widgets.inactive = widgets.hovered;
            widgets.active = widgets.hovered;
        }
        Some(PreviewState::Active) => {
            widgets.inactive = widgets.active;
            widgets.hovered = widgets.active;
        }
        Some(PreviewState::Idle) => {
            widgets.hovered = widgets.inactive;
            widgets.active = widgets.inactive;
        }
        _ => {}
    }
}

/// Writes a menu row's look over `style`: the fill under the pointer, while
/// pressed and behind an open submenu, the text colours, the corners, the
/// row's least height and the space between rows.
///
/// A row's fill and border at rest stay what its container gives it: none in
/// a menu, whose style egui writes first, and the theme's in a list.
pub fn apply_menu_row_style(style: &mut egui::Style, menu_row: &MenuRowStyle) {
    let widgets = &mut style.visuals.widgets;
    widgets.inactive.fg_stroke.color = to_egui_color(menu_row.text);
    widgets.inactive.corner_radius = egui::CornerRadius::same(menu_row.corner_radius);
    for (widget_state, fill) in [
        (&mut widgets.hovered, menu_row.fill_hover),
        (&mut widgets.active, menu_row.fill_active),
        (&mut widgets.open, menu_row.fill_hover),
    ] {
        widget_state.weak_bg_fill = to_egui_color(fill);
        widget_state.fg_stroke.color = to_egui_color(menu_row.text_hover);
        widget_state.corner_radius = egui::CornerRadius::same(menu_row.corner_radius);
    }
    style.spacing.interact_size.y = menu_row.height;
    style.spacing.item_spacing.y = menu_row.gap;
}

/// The style every editor menu is drawn with: egui's own menu style, then the
/// menu row's look from the last installed theme.
///
/// A menu's popup starts from the context's style, not from the `Ui` that
/// opened it, so a menu is given this function rather than a scope around it.
/// egui carries the function from a menu to its submenus. It is a plain
/// function in this crate, which never reloads, so egui never holds code from
/// a reloadable image.
pub fn apply_editor_menu_style(style: &mut egui::Style) {
    egui::containers::menu::menu_style(style);
    apply_menu_row_style(style, &editor_tokens().menu_row);
}

/// The menu configuration a menu button opens its menu with, so the menu and
/// its submenus are drawn with [`apply_editor_menu_style`].
pub fn build_editor_menu_configuration() -> egui::containers::menu::MenuConfig {
    egui::containers::menu::MenuConfig::new().style(apply_editor_menu_style)
}

/// Runs `add_contents` with the value field's look ([`apply_field_style`]),
/// then gives `ui` its own style back.
pub fn draw_in_field_style<R>(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let field = editor_tokens().field;
    draw_in_style(ui, |style| apply_field_style(style, &field), add_contents)
}

/// The border a value field draws while text is typed into it.
pub fn build_field_focus_stroke() -> egui::Stroke {
    let field = editor_tokens().field;
    build_border_stroke(field.border_width, field.border_focused)
}

/// The space around the text of a text field: `editor.field.text_margin`, with
/// `editor.field.text_inset_left` more on the left.
pub fn build_text_field_margin() -> egui::Margin {
    let field = editor_tokens().field;
    let [side_margin, vertical_margin] = field.text_margin;
    egui::Margin {
        left: (side_margin + field.text_inset_left) as i8,
        right: side_margin as i8,
        top: vertical_margin as i8,
        bottom: vertical_margin as i8,
    }
}

/// Adds `text_edit` with the value field's look and at least the field's
/// height, its text centred in it, and paints the focused border while text is
/// typed into it.
///
/// egui sizes a text box by its text alone, not by the interact height the
/// field's look sets, so the height is given to the text box itself.
pub fn draw_field_text_edit(ui: &mut egui::Ui, text_edit: egui::TextEdit<'_>) -> egui::Response {
    let field = editor_tokens().field;
    let response = draw_in_style(
        ui,
        |style| apply_field_style(style, &field),
        |ui| {
            ui.add(
                text_edit
                    .min_size(egui::vec2(0.0, field.height))
                    .vertical_align(egui::Align::Center),
            )
        },
    );
    if response.has_focus() || crate::preview::active_preview_state() == Some(PreviewState::Active)
    {
        ui.painter().rect_stroke(
            response.rect,
            field.corner_radius,
            build_field_focus_stroke(),
            egui::StrokeKind::Inside,
        );
    }
    response
}

/// Runs `add_contents` with the check box's look ([`apply_check_box_style`])
/// for a box that is ticked when `is_checked` is, then gives `ui` its own
/// style back.
pub fn draw_in_check_box_style<R>(
    ui: &mut egui::Ui,
    is_checked: bool,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let check_box = editor_tokens().check_box;
    draw_in_style(
        ui,
        |style| apply_check_box_style(style, &check_box, is_checked),
        add_contents,
    )
}

/// Runs `add_contents` with the menu row's look ([`apply_menu_row_style`]),
/// then gives `ui` its own style back. A dropdown's list and the command
/// palette draw their rows through it; a menu is given
/// [`apply_editor_menu_style`] instead.
pub fn draw_in_menu_row_style<R>(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let menu_row = editor_tokens().menu_row;
    draw_in_style(
        ui,
        |style| apply_menu_row_style(style, &menu_row),
        add_contents,
    )
}

/// Runs `add_contents` with the list row's height as the least height of
/// every row egui draws inside it and the list's row gap between them, then
/// gives `ui` its own style back. A tree's or a list's selectable rows are
/// drawn through it, so each one is `editor.metrics.list_row_height` tall and
/// `editor.metrics.list_row_gap` from the next.
pub fn draw_in_list_row_style<R>(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let list_metrics = editor_metrics();
    draw_in_style(
        ui,
        |style| {
            style.spacing.interact_size.y = list_metrics.list_row_height;
            style.spacing.item_spacing.y = list_metrics.list_row_gap;
        },
        add_contents,
    )
}

/// Draws a panel's tool row: `add_contents` left to right across the panel,
/// centred in a row `editor.metrics.tool_row_height` tall.
pub fn draw_tool_row<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let tool_row_height = editor_metrics().tool_row_height;
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), tool_row_height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_height(tool_row_height);
            add_contents(ui)
        },
    )
    .inner
}

/// Runs `add_contents` with `apply_look` written over `ui`'s style, then puts
/// the style back. The same `Ui` is used throughout, so the scope changes no
/// layout: only what `add_contents` adds is drawn with the look.
fn draw_in_style<R>(
    ui: &mut egui::Ui,
    apply_look: impl FnOnce(&mut egui::Style),
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let previous_style = ui.style().clone();
    apply_look(ui.style_mut());
    let contents_return_value = add_contents(ui);
    ui.set_style(previous_style);
    contents_return_value
}

/// One state's fills, border, text colour and corners, written over
/// `widget_state`. The text stroke keeps its width.
fn write_widget_state(
    widget_state: &mut egui::style::WidgetVisuals,
    fill: Rgba,
    border: egui::Stroke,
    text_color: Rgba,
    corner_radius: u8,
) {
    widget_state.bg_fill = to_egui_color(fill);
    widget_state.weak_bg_fill = to_egui_color(fill);
    widget_state.bg_stroke = border;
    widget_state.fg_stroke.color = to_egui_color(text_color);
    widget_state.corner_radius = egui::CornerRadius::same(corner_radius);
}

/// A border as egui draws it. A colour with zero alpha is no border at all,
/// width included, because egui takes a border's width out of a widget's
/// inner margin.
fn build_border_stroke(border_width: f32, border_color: Rgba) -> egui::Stroke {
    if border_color.0[3] == 0 {
        egui::Stroke::NONE
    } else {
        egui::Stroke::new(border_width, to_egui_color(border_color))
    }
}

/// A colour a module published for its own command's dots.
///
/// The module owns these values, so the theme does not: it names a status in
/// RGBA and the editor paints it as given. The conversion stays here, beside
/// the token-to-egui one, so the shell never spells a colour itself.
pub fn build_published_color(rgba: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3])
}

/// Mixes two role colours. `mix_fraction` is how far the result lies from
/// `from_color` towards `to_color`, clamped to 0..=1.
///
/// A gradient between two theme colours is not a token of its own, so the
/// mixing lives here with the token-to-egui conversion: the one place allowed
/// to build a colour, and the place a caller looks for the roles it may use.
pub fn mix_colors(from_color: Color32, to_color: Color32, mix_fraction: f32) -> Color32 {
    let clamped_fraction = mix_fraction.clamp(0.0, 1.0);
    let mix_channel = |a: u8, b: u8| {
        (f32::from(a) * (1.0 - clamped_fraction) + f32::from(b) * clamped_fraction) as u8
    };
    Color32::from_rgba_unmultiplied(
        mix_channel(from_color.r(), to_color.r()),
        mix_channel(from_color.g(), to_color.g()),
        mix_channel(from_color.b(), to_color.b()),
        mix_channel(from_color.a(), to_color.a()),
    )
}

/// One theme colour as the linear-light RGBA a renderer draws with.
///
/// A theme colour is sRGB, which is what egui paints; a renderer's target takes
/// linear light, so every colour that leaves this crate for a renderer goes
/// through here - the one conversion, next to the one place allowed to build a
/// colour.
pub fn to_linear_color(color: Color32) -> [f32; 4] {
    /// One sRGB-encoded channel as linear light.
    fn decode_srgb_channel(encoded_channel: u8) -> f32 {
        let encoded_fraction = f32::from(encoded_channel) / 255.0;
        if encoded_fraction <= 0.04045 {
            encoded_fraction / 12.92
        } else {
            ((encoded_fraction + 0.055) / 1.055).powf(2.4)
        }
    }
    [
        decode_srgb_channel(color.r()),
        decode_srgb_channel(color.g()),
        decode_srgb_channel(color.b()),
        f32::from(color.a()) / 255.0,
    ]
}

/// One linear-light RGBA colour as the sRGB colour egui paints with.
///
/// The inverse of [`to_linear_color`]: colour channels are gamma-encoded and
/// alpha is only scaled, so egui paints a scene colour converted here the way
/// the renderer draws it.
pub fn from_linear_color(linear_color: [f32; 4]) -> Color32 {
    let clamped_color = linear_color.map(|channel| channel.clamp(0.0, 1.0));
    Color32::from_rgba_unmultiplied(
        egui::ecolor::gamma_u8_from_linear_f32(clamped_color[0]),
        egui::ecolor::gamma_u8_from_linear_f32(clamped_color[1]),
        egui::ecolor::gamma_u8_from_linear_f32(clamped_color[2]),
        egui::ecolor::linear_u8_from_linear_f32(clamped_color[3]),
    )
}

/// The scene's selection orange as egui paints it.
///
/// The shell paints the marquee in this colour, so a marquee and the selection
/// marks it encloses use the renderer's one selection orange.
pub fn scene_selection_color() -> Color32 {
    from_linear_color(pill_renderer_api::editor::SELECTION_COLOR)
}

/// Paints the selected row's tinted background and its left accent bar over
/// `row_rect`.
///
/// The background is the `selection` colour and the bar the `selection_bar`
/// one, the theme's `shape.selected_row_bar_width` wide. A widget that already
/// fills its row with the `selection` colour calls [`paint_selected_row_bar`]
/// instead.
pub fn paint_selected_row(ui: &egui::Ui, row_rect: egui::Rect) {
    ui.painter()
        .rect_filled(row_rect, egui::CornerRadius::ZERO, palette().selection);
    paint_selected_row_bar(ui, row_rect);
}

/// Paints only the selected row's left accent bar.
///
/// Use it for a widget that already fills its row with the `selection` colour,
/// as the Entities list does.
pub fn paint_selected_row_bar(ui: &egui::Ui, row_rect: egui::Rect) {
    let selected_row_bar_width =
        read_resolved_theme(|resolved| resolved.theme.shape.selected_row_bar_width);
    let bar_rect = egui::Rect::from_min_size(
        row_rect.left_top(),
        egui::vec2(selected_row_bar_width, row_rect.height()),
    );
    ui.painter()
        .rect_filled(bar_rect, egui::CornerRadius::ZERO, palette().selection_bar);
}

// =============================================================================
// The editor's theme
// =============================================================================

/// The editor's look as a complete theme: one flat, compact dark style.
///
/// The palette is near-black panels with a crimson accent for the active tab
/// and the selected row's bar. Controls are compact and draw their text in
/// Inter and JetBrains Mono.
pub fn default_theme() -> Theme {
    let mut theme = Theme::fallback();
    theme.name = "editor".to_owned();
    theme.dark_mode = true;
    theme.palette.frame = Rgba::rgb(18, 18, 20);
    theme.palette.panel = Rgba::rgb(26, 26, 29);
    // The line the caption shows while a session runs: a plain blue, so it
    // reads as "live" rather than as the crimson accent the editor uses.
    theme.palette.caption_accent = Rgba::rgb(79, 139, 255);
    theme.palette.panel_raised = Rgba::rgb(35, 35, 39);
    theme.palette.control = Rgba::rgb(42, 42, 48);
    theme.palette.well = Rgba::rgb(17, 17, 19);
    theme.palette.line = Rgba::rgb(46, 46, 52);
    theme.palette.text = Rgba::rgb(201, 201, 208);
    theme.palette.text_strong = Rgba::rgb(240, 240, 244);
    theme.palette.text_muted = Rgba::rgb(138, 138, 147);
    // The crimson accent: the active tab's underline and the selected row's
    // bar.
    theme.palette.accent = Rgba::rgb(200, 53, 63);
    theme.palette.accent_hot = Rgba::rgb(224, 69, 80);
    theme.palette.success = Rgba::rgb(111, 191, 115);
    theme.palette.warning = Rgba::rgb(224, 176, 64);
    theme.palette.danger = Rgba::rgb(229, 72, 77);
    // The selected row: a dark crimson tint under the accent bar.
    theme.palette.selection = Rgba::rgb(58, 28, 32);
    theme.palette.selection_bar = Rgba::rgb(200, 53, 63);
    // A floating panel over the scene: the panel colour at half strength,
    // edged by a faint dark line rather than a light one.
    theme.palette.overlay = Rgba::with_alpha(26, 26, 29, 128);
    theme.palette.overlay_border = Rgba::with_alpha(0, 0, 0, 46);
    // The console's log colours follow the terminal's: debug blue, info green,
    // warn yellow, error red, trace magenta.
    theme.palette.log_info = Rgba::rgb(111, 191, 115);
    theme.palette.log_debug = Rgba::rgb(106, 168, 224);
    theme.palette.log_trace = Rgba::rgb(190, 130, 214);
    theme.palette.log_warn = Rgba::rgb(224, 176, 64);
    theme.palette.log_error = Rgba::rgb(229, 72, 77);
    theme.palette.log_target = Rgba::rgb(86, 182, 194);
    theme.palette.log_dim = Rgba::rgb(120, 120, 130);
    theme.palette.log_stripe = Rgba::rgb(31, 31, 35);

    theme.shape.corner_radius = 4;
    theme.shape.window_corner_radius = 5;
    theme.shape.menu_corner_radius = 6;
    theme.shape.window_stroke = TokenStroke::new(1.0, Rgba::rgb(46, 46, 52));
    theme.shape.window_shadow = TokenShadow::new([0, 8], 24, 0, Rgba::with_alpha(0, 0, 0, 160));
    theme.shape.popup_shadow = TokenShadow::new([0, 8], 24, 0, Rgba::with_alpha(0, 0, 0, 115));
    theme.shape.selection_stroke = TokenStroke::new(1.0, Rgba::rgb(240, 240, 244));
    theme.shape.tab_underline_width = 2.0;
    theme.shape.selected_row_bar_width = 3.0;

    // The four interactive states are the button's: the fill shows the state
    // and none of them draws an outline. `noninteractive` is not a button's
    // and keeps one, in the `line` colour. A button's fill is the weak fill
    // (`control`, then `control_hover`). The strong fill is the scroll bar
    // handle's: `control_hover` at rest, `line_hover` under the pointer and
    // `line_strong` while dragged. Few other egui widgets read it, and the
    // editor's own fields, check boxes and sliders set their fills themselves.
    theme.widgets = WidgetStates {
        noninteractive: build_widget_style(
            Rgba::rgb(26, 26, 29),
            Rgba::rgb(26, 26, 29),
            Some((1.0, Rgba::rgb(46, 46, 52))),
            Rgba::rgb(201, 201, 208),
        ),
        inactive: build_widget_style(
            theme.editor.palette.control_hover,
            Rgba::rgb(42, 42, 48),
            None,
            Rgba::rgb(201, 201, 208),
        ),
        hovered: build_widget_style(
            theme.editor.palette.line_hover,
            Rgba::rgb(52, 52, 58),
            None,
            Rgba::rgb(240, 240, 244),
        ),
        active: build_widget_style(
            theme.editor.palette.line_strong,
            Rgba::rgb(52, 52, 58),
            None,
            Rgba::rgb(240, 240, 244),
        ),
        open: build_widget_style(
            Rgba::rgb(52, 52, 58),
            Rgba::rgb(52, 52, 58),
            None,
            Rgba::rgb(240, 240, 244),
        ),
    };

    // Compact metrics: tight item spacing and a compact control size.
    theme.spacing.item_spacing = [6.0, 3.0];
    theme.spacing.button_padding = [8.0, 4.0];
    theme.spacing.interact_size = [24.0, 20.0];
    theme.spacing.window_margin = 10.0;
    theme.spacing.menu_margin = 4.0;
    theme.spacing.indent = 16.0;
    theme.spacing.slider_width = 120.0;
    theme.spacing.slider_rail_height = 4.0;
    theme.spacing.icon_width = 14.0;
    theme.spacing.icon_width_inner = 8.0;
    theme.spacing.icon_spacing = 6.0;
    theme.spacing.menu_width = 0.0;
    theme.spacing.tooltip_width = 500.0;
    theme.spacing.combo_width = 0.0;
    theme.spacing.combo_height = 220.0;
    theme.spacing.text_edit_width = 220.0;
    theme.spacing.menu_spacing = 2.0;
    theme.spacing.scroll_bar_width = 8.0;
    theme.spacing.scroll_floating = true;
    theme.spacing.scroll_handle_always_visible = true;

    // The four named styles are the design board's: field labels at 12, and
    // the SemiBold entity name, group headings and axis letters.
    use pill_ui_theme::FontFamilyName::{Monospace, Proportional, Semibold};
    theme.text_styles = [
        ("small", 11.0, Proportional),
        ("body", 12.5, Proportional),
        ("button", 12.5, Proportional),
        ("monospace", 12.0, Monospace),
        ("heading", 14.0, Proportional),
        (LABEL_TEXT_STYLE, 12.0, Proportional),
        (ENTITY_NAME_TEXT_STYLE, 14.0, Semibold),
        (SECTION_HEADING_TEXT_STYLE, 11.0, Semibold),
        (AXIS_LETTER_TEXT_STYLE, 11.0, Semibold),
    ]
    .into_iter()
    .map(|(name, size, family)| (name.to_owned(), pill_ui_theme::TextStyle::new(size, family)))
    .collect();
    theme
}

/// The text style a field row's label draws in.
pub const LABEL_TEXT_STYLE: &str = "label";
/// The text style the Inspector draws the selected entity's name in.
pub const ENTITY_NAME_TEXT_STYLE: &str = "entity_name";
/// The text style a heading that names a group of rows draws in.
pub const SECTION_HEADING_TEXT_STYLE: &str = "section_heading";
/// The text style a vector row's X, Y and Z letters draw in.
pub const AXIS_LETTER_TEXT_STYLE: &str = "axis_letter";

/// The egui text style the theme names `style_name`, or the body style when
/// `style` does not define it.
///
/// egui panics on a named style its `Style` does not hold, and a style built
/// without the editor's theme - a test's, or one before the first install -
/// holds none of the editor's names.
pub fn resolve_named_text_style(style: &egui::Style, style_name: &str) -> egui::TextStyle {
    let named_style = egui::TextStyle::Name(style_name.into());
    if style.text_styles.contains_key(&named_style) {
        named_style
    } else {
        egui::TextStyle::Body
    }
}

// =============================================================================
// The theme layers
// =============================================================================

/// Where one layer of the editor's theme came from.
///
/// The executable merges the layers in this order and the shell installs the
/// result. The generation number goes up whenever the merged theme changes,
/// so a shell that was reloaded can tell whether it still paints the theme the
/// executable resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ThemeLayer {
    /// The editor's own default, built in code.
    Code,
    /// The user's file, named by the `theme` preference.
    User,
    /// The project's theme under `res/editor/`: the file `editor.theme` names
    /// in the project's settings, or `editor/editor.theme` when the project
    /// has that file and the setting names none.
    Project,
}

impl ThemeLayer {
    /// The layer's name, as the logs and `dump theme` spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

impl std::fmt::Display for ThemeLayer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.name())
    }
}

/// One layer of a resolved theme: where it came from and, for a file, which
/// path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeLayerSource {
    /// Which layer this is.
    pub layer: ThemeLayer,
    /// The file the layer loaded, when it loaded one.
    pub path: Option<String>,
}

impl ThemeLayerSource {
    /// The code default, which has no file.
    pub fn code_default() -> Self {
        Self {
            layer: ThemeLayer::Code,
            path: None,
        }
    }

    /// The user's file at `path`.
    pub fn from_user_file(path: impl Into<String>) -> Self {
        Self {
            layer: ThemeLayer::User,
            path: Some(path.into()),
        }
    }

    /// The project's file at `path`.
    pub fn from_project_file(path: impl Into<String>) -> Self {
        Self {
            layer: ThemeLayer::Project,
            path: Some(path.into()),
        }
    }

    /// The path this layer loaded, or `none` for the code default.
    pub fn path_text(&self) -> &str {
        self.path.as_deref().unwrap_or("none")
    }
}

/// The layer names joined as the logs and `dump theme` print them
/// (`code,user,project`).
pub fn format_layer_names(layers: &[ThemeLayerSource]) -> String {
    layers
        .iter()
        .map(|layer_source| layer_source.layer.name())
        .collect::<Vec<_>>()
        .join(",")
}

/// What the user's `theme` preference selected.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UserThemeSelection {
    /// The preference is absent or blank: no user layer.
    #[default]
    None,
    /// A bare theme name such as `dark` or `light`, left over from a preference
    /// that named a theme instead of a file. The executable warns about it and
    /// adds no layer.
    LegacyName(String),
    /// A theme file, absolute or relative to the editor's state directory.
    File(std::path::PathBuf),
}

impl UserThemeSelection {
    /// Reads the value of the `theme` preference.
    ///
    /// A value ending in `.theme`, `.yaml` or `.yml` names a file. Anything
    /// else is a bare theme name, which adds no layer. A relative path is
    /// joined to `state_directory`, the folder that holds the preferences
    /// file. A missing or blank value selects [`UserThemeSelection::None`].
    pub fn from_preference(
        preference_text: Option<&str>,
        state_directory: &std::path::Path,
    ) -> Self {
        let Some(preference_text) = preference_text
            .map(str::trim)
            .filter(|text| !text.is_empty())
        else {
            return Self::None;
        };
        if preference_text.ends_with(".theme")
            || preference_text.ends_with(".yaml")
            || preference_text.ends_with(".yml")
        {
            let path = std::path::Path::new(preference_text);
            return Self::File(if path.is_absolute() {
                path.to_path_buf()
            } else {
                state_directory.join(path)
            });
        }
        Self::LegacyName(preference_text.to_string())
    }
}

/// The result of merging the layers over the code default.
#[derive(Clone, Debug)]
pub struct ThemeMerge {
    /// The merged theme.
    pub theme: Theme,
    /// The layers that were merged, in apply order; the code default is always
    /// first.
    pub layers: Vec<ThemeLayerSource>,
    /// The layers that were refused and left out, each with the reason.
    pub refused_layers: Vec<(ThemeLayer, String)>,
}

/// Merges `user_layer` and then `project_layer` over `code_theme` and refuses
/// a bad layer on its own.
///
/// A refused layer is skipped and named in [`ThemeMerge::refused_layers`], so
/// one broken item never costs the other layer's values.
/// [`ThemeMerge::layers`] lists only the layers that were applied.
pub fn merge_layers(
    code_theme: &Theme,
    user_layer: Option<(&ThemeLayerSource, &pill_ui_theme::ThemeOverrides)>,
    project_layer: Option<(&ThemeLayerSource, &pill_ui_theme::ThemeOverrides)>,
) -> ThemeMerge {
    let mut theme_merge = ThemeMerge {
        theme: code_theme.clone(),
        layers: vec![ThemeLayerSource::code_default()],
        refused_layers: Vec::new(),
    };
    for (layer_source, overrides) in [user_layer, project_layer].into_iter().flatten() {
        match theme_merge.theme.merged_with(overrides) {
            Ok(theme) => {
                theme_merge.theme = theme;
                theme_merge.layers.push(layer_source.clone());
            }
            Err(error) => theme_merge
                .refused_layers
                .push((layer_source.layer, error.to_string())),
        }
    }
    theme_merge
}

/// One widget state's look: fills, an optional outline and a text colour.
fn build_widget_style(
    bg_fill: Rgba,
    weak_bg_fill: Rgba,
    outline: Option<(f32, Rgba)>,
    text_color: Rgba,
) -> WidgetStyle {
    WidgetStyle {
        bg_fill,
        weak_bg_fill,
        bg_stroke: match outline {
            Some((width, outline_color)) => TokenStroke::new(width, outline_color),
            None => TokenStroke::new(0.0, Rgba::with_alpha(0, 0, 0, 0)),
        },
        fg_stroke: TokenStroke::new(1.0, text_color),
        // The button's and the field's corner radius.
        corner_radius: 4,
        expansion: 0.0,
    }
}

/// Converts a theme colour to an egui colour, keeping its straight (not
/// premultiplied) alpha.
pub fn to_egui_color(theme_color: Rgba) -> Color32 {
    let [red, green, blue, alpha] = theme_color.0;
    Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}

// =============================================================================
// Applying the theme
// =============================================================================

/// Installs `theme` on `egui_context` and records it as the editor's look.
///
/// The executable merges the layers and the shell installs the result, passing
/// the layers and the generation the theme came from. A context created later
/// (a pop-out window, the no-shell fallback) calls [`apply_current_theme`] to
/// install the recorded theme. The install goes through the UI kit with
/// `append_editor_fonts` as its callback: a font a theme layer names leads each
/// UI family, the editor's own fonts follow it, and each icon family leads with
/// its Phosphor face.
pub fn apply_theme(
    egui_context: &Context,
    theme: &Theme,
    layers: &[ThemeLayerSource],
    generation: u64,
    theme_fonts: &kit::style::ThemeFonts,
) {
    // Step 1: store the theme in the record when it changed, and count this
    // install.
    let (contexts, should_log) = {
        let mut record = resolved_theme()
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let has_theme_changed = record.theme != *theme
            || record.layers != layers
            || record.generation != generation
            || record.theme_fonts != *theme_fonts;
        if has_theme_changed {
            record.theme = theme.clone();
            record.palette = Palette::from_theme(theme);
            record.editor_colors = EditorColors::from_theme(theme);
            record.layers = layers.to_vec();
            record.generation = generation;
            record.theme_fonts = theme_fonts.clone();
        }
        record.context_install_count += 1;
        let should_log = !record.has_installed_theme || has_theme_changed;
        record.has_installed_theme = true;
        (record.context_install_count, should_log)
    };
    // Step 2: log once per resolved theme, not once per context, so a pop-out
    // that registers the same theme joins the count without logging again.
    if should_log {
        let user_layer_path = layers
            .iter()
            .find(|layer_source| layer_source.layer == ThemeLayer::User)
            .map_or("none", ThemeLayerSource::path_text);
        let project_layer_path = layers
            .iter()
            .find(|layer_source| layer_source.layer == ThemeLayer::Project)
            .map_or("none", ThemeLayerSource::path_text);
        pill_core::info!(
            target: telemetry_target::EDITOR,
            layers = %format_layer_names(layers),
            user = %user_layer_path,
            project = %project_layer_path,
            generation,
            contexts,
            accent = %theme.palette.accent.hex(),
            corner = theme.shape.corner_radius,
            "theme applied"
        );
    }
    // Step 3: install `theme` and its fonts on this context. The signature is
    // new for each context. Fonts belong to the context, so a pop-out gets
    // them even when the main context already had them.
    let mut font_signature = kit::style::FontSignature::default();
    let fonts_installed = kit::style::install(
        egui_context,
        theme,
        theme_fonts,
        append_editor_fonts,
        &mut font_signature,
    );
    if fonts_installed {
        pill_core::info!(
            target: telemetry_target::EDITOR,
            signature = %font_signature,
            "fonts installed"
        );
    }
    // Step 4: a label is not selectable, so a press on it reaches the row or
    // the panel under it. A text field selects its text whatever this says.
    egui_context.all_styles_mut(|egui_style| egui_style.interaction.selectable_labels = false);
}

/// Appends the editor's own families to `font_definitions`: Inter for the UI,
/// JetBrains Mono for code and numbers, then the icon families and the logo's
/// own family.
/// Phosphor joins no UI family, because its regular font also maps the
/// lowercase Latin letters, with empty glyphs.
pub(crate) fn append_editor_fonts(font_definitions: &mut egui::FontDefinitions) {
    font_definitions.font_data.insert(
        BODY_FONT_KEY.to_owned(),
        Arc::new(egui::FontData::from_static(BODY_FONT_BYTES)),
    );
    font_definitions.font_data.insert(
        MONOSPACE_FONT_KEY.to_owned(),
        Arc::new(egui::FontData::from_static(MONOSPACE_FONT_BYTES)),
    );
    font_definitions
        .font_data
        .insert(SEMIBOLD_FONT_KEY.to_owned(), Arc::new(semibold_font_data()));
    // The kit builds the semibold family after this callback: the theme's
    // semibold font, then this face, then the proportional family.
    font_definitions
        .families
        .entry(egui::FontFamily::Name(kit::style::SEMIBOLD_FAMILY.into()))
        .or_default()
        .push(SEMIBOLD_FONT_KEY.to_owned());
    for (family, key) in [
        (egui::FontFamily::Proportional, BODY_FONT_KEY),
        (egui::FontFamily::Monospace, MONOSPACE_FONT_KEY),
    ] {
        let family_font_keys = font_definitions.families.entry(family).or_default();
        // A theme layer's font is what the layer asked for. Inter and
        // JetBrains Mono are the fallback the editor ships, so they go behind
        // it and ahead of egui's default fonts.
        let insertion_index = family_font_keys
            .iter()
            .take_while(|name| kit::style::is_theme_font(name))
            .count();
        family_font_keys.insert(insertion_index, key.to_owned());
    }
    crate::icons::append_font_definitions(font_definitions);
    crate::brand::append_font_definitions(font_definitions);
}

/// Inter's variable font drawn at the semibold weight.
fn semibold_font_data() -> egui::FontData {
    egui::FontData::from_static(BODY_FONT_BYTES).tweak(egui::FontTweak {
        coords: egui::epaint::text::VariationCoords::new([(b"wght", SEMIBOLD_WEIGHT)]),
        ..egui::FontTweak::default()
    })
}

/// Installs the theme the editor last recorded on `egui_context`.
///
/// A pop-out window and the no-shell fallback call this, so every context
/// paints with the same tokens as the main one.
pub fn apply_current_theme(egui_context: &Context) {
    let (theme, layers, generation, fonts) = read_resolved_theme(|resolved| {
        (
            resolved.theme.clone(),
            resolved.layers.clone(),
            resolved.generation,
            resolved.theme_fonts.clone(),
        )
    });
    apply_theme(egui_context, &theme, &layers, generation, &fonts);
}

// =============================================================================
// The dock's style
// =============================================================================

/// The colour of the line along the caption strip's bottom edge, while there is
/// one to draw.
///
/// Returns `None` in edit mode, where the caption has no line. While a session
/// runs, the line is the theme's [`Palette::caption_accent`]. It is the only
/// colour the editor adds to show that a game is live. A paused session is
/// still a running one, so it keeps the line; the play controls already show
/// that it is paused.
pub fn select_caption_line_color(theme: &Theme, run_mode: RunMode) -> Option<Color32> {
    if run_mode != RunMode::Playing {
        return None;
    }
    Some(Palette::from_theme(theme).caption_accent)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The record is shared by the whole process, so the tests that install
    /// into it take turns. Otherwise a parallel test's install would change the
    /// state that another test is checking.
    static RECORD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_theme_record() -> std::sync::MutexGuard<'static, ()> {
        RECORD_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A fresh context with the code default installed.
    fn build_themed_context() -> Context {
        let egui_context = Context::default();
        apply_theme(
            &egui_context,
            &default_theme(),
            &[ThemeLayerSource::code_default()],
            1,
            &kit::style::ThemeFonts::default(),
        );
        egui_context
    }

    #[test]
    fn the_installed_style_carries_the_theme_tokens() {
        let _record_guard = lock_theme_record();
        let egui_context = build_themed_context();
        let theme = default_theme();
        let style = egui_context.style_of(egui::Theme::Dark);
        let visuals = &style.visuals;
        assert_eq!(visuals.panel_fill, to_egui_color(theme.palette.panel));
        assert_eq!(visuals.window_fill, to_egui_color(theme.palette.panel));
        assert_eq!(visuals.window_stroke.width, 1.0);
        assert_eq!(
            visuals.window_stroke.color,
            to_egui_color(theme.palette.line)
        );
        assert_eq!(
            visuals.window_corner_radius,
            egui::CornerRadius::same(theme.shape.window_corner_radius)
        );
        assert_eq!(visuals.extreme_bg_color, to_egui_color(theme.palette.well));
        assert_eq!(
            visuals.faint_bg_color,
            to_egui_color(theme.palette.panel_raised)
        );
        assert_eq!(
            visuals.selection.bg_fill,
            to_egui_color(theme.palette.selection)
        );
        assert_eq!(
            visuals.selection.stroke.color,
            to_egui_color(theme.shape.selection_stroke.color)
        );
        assert_eq!(
            visuals.hyperlink_color,
            to_egui_color(theme.palette.accent_hot)
        );
        assert!(visuals.slider_trailing_fill);
        assert_eq!(
            visuals.window_shadow.offset,
            theme.shape.window_shadow.offset
        );
        assert_eq!(visuals.window_shadow.blur, theme.shape.window_shadow.blur);
    }

    /// The installed style turns label selection off in both egui themes.
    #[test]
    fn labels_are_not_selectable() {
        let _record_guard = lock_theme_record();
        let egui_context = build_themed_context();
        for egui_theme in [egui::Theme::Dark, egui::Theme::Light] {
            assert!(
                !egui_context
                    .style_of(egui_theme)
                    .interaction
                    .selectable_labels,
                "{egui_theme:?}: a label's text can be selected"
            );
        }
    }

    #[test]
    fn the_installed_style_carries_the_widget_states() {
        let _record_guard = lock_theme_record();
        let egui_context = build_themed_context();
        let theme = default_theme();
        let style = egui_context.style_of(egui::Theme::Dark);
        let widgets = &style.visuals.widgets;
        assert_eq!(
            widgets.noninteractive.bg_fill,
            to_egui_color(theme.widgets.noninteractive.bg_fill)
        );
        assert_eq!(
            widgets.noninteractive.fg_stroke.color,
            to_egui_color(theme.widgets.noninteractive.fg_stroke.color)
        );
        assert_eq!(
            widgets.inactive.bg_fill,
            to_egui_color(theme.widgets.inactive.bg_fill)
        );
        assert_eq!(
            widgets.inactive.bg_stroke.width,
            theme.widgets.inactive.bg_stroke.width
        );
        assert_eq!(
            widgets.hovered.bg_fill,
            to_egui_color(theme.widgets.hovered.bg_fill)
        );
        assert_eq!(
            widgets.hovered.bg_stroke.color,
            to_egui_color(theme.widgets.hovered.bg_stroke.color)
        );
        assert_eq!(
            widgets.active.bg_fill,
            to_egui_color(theme.widgets.active.bg_fill)
        );
        assert_eq!(
            widgets.active.bg_stroke.color,
            to_egui_color(theme.widgets.active.bg_stroke.color)
        );
        assert_eq!(
            widgets.open.bg_fill,
            to_egui_color(theme.widgets.open.bg_fill)
        );
        for widget_state in [
            &widgets.noninteractive,
            &widgets.inactive,
            &widgets.hovered,
            &widgets.active,
            &widgets.open,
        ] {
            assert_eq!(
                widget_state.corner_radius,
                egui::CornerRadius::same(theme.widgets.inactive.corner_radius)
            );
        }
    }

    #[test]
    fn the_installed_style_carries_the_metrics_and_text() {
        let _record_guard = lock_theme_record();
        let egui_context = build_themed_context();
        let theme = default_theme();
        let style = egui_context.style_of(egui::Theme::Dark);
        assert_eq!(
            style.spacing.item_spacing,
            egui::vec2(theme.spacing.item_spacing[0], theme.spacing.item_spacing[1])
        );
        assert_eq!(
            style.spacing.button_padding,
            egui::vec2(
                theme.spacing.button_padding[0],
                theme.spacing.button_padding[1]
            )
        );
        assert_eq!(
            style.spacing.interact_size,
            egui::vec2(
                theme.spacing.interact_size[0],
                theme.spacing.interact_size[1]
            )
        );
        assert_eq!(style.spacing.scroll.floating, theme.spacing.scroll_floating);
        // The handle shows at rest, in the three line and control greys.
        let scroll_style = style.spacing.scroll;
        assert!(!scroll_style.foreground_color);
        assert_eq!(scroll_style.dormant_handle_opacity, 1.0);
        assert_eq!(scroll_style.active_handle_opacity, 1.0);
        assert_eq!(scroll_style.interact_handle_opacity, 1.0);
        let editor_palette = theme.editor.palette;
        for (widget_state, handle_colour) in [
            (
                &style.visuals.widgets.inactive,
                editor_palette.control_hover,
            ),
            (&style.visuals.widgets.hovered, editor_palette.line_hover),
            (&style.visuals.widgets.active, editor_palette.line_strong),
        ] {
            assert_eq!(widget_state.bg_fill, to_egui_color(handle_colour));
        }
        assert_eq!(
            style.spacing.scroll.bar_width,
            theme.spacing.scroll_bar_width
        );
        for (name, key) in [
            ("body", egui::TextStyle::Body),
            ("monospace", egui::TextStyle::Monospace),
            ("heading", egui::TextStyle::Heading),
            ("small", egui::TextStyle::Small),
        ] {
            let text_style_token = &theme.text_styles[name];
            assert_eq!(
                style.text_styles[&key].size, text_style_token.size,
                "{name}"
            );
        }
        assert_eq!(egui_context.theme(), egui::Theme::Dark);
    }

    /// The default theme's representative values: a crimson accent on
    /// near-black panels and tight corners.
    #[test]
    fn the_default_theme_has_the_representative_values() {
        let theme = default_theme();
        assert_eq!(theme.palette.accent, Rgba::rgb(200, 53, 63));
        assert_eq!(theme.palette.selection_bar, theme.palette.accent);
        assert!(theme.palette.frame.0[0] < 24, "the frame is near-black");
        assert_eq!(theme.shape.corner_radius, 4);
        assert!(
            theme.spacing.tooltip_width > 0.0,
            "a tooltip's text wraps at this width, so a zero would show one character per line"
        );
    }

    #[test]
    fn the_recorded_palette_is_the_installed_theme() {
        let _record_guard = lock_theme_record();
        let egui_context = Context::default();
        let theme = default_theme();
        apply_theme(
            &egui_context,
            &theme,
            &[ThemeLayerSource::code_default()],
            1,
            &kit::style::ThemeFonts::default(),
        );
        let palette = palette();
        assert_eq!(palette.panel, to_egui_color(theme.palette.panel));
        assert_eq!(text(), to_egui_color(theme.palette.text));
        assert_eq!(text_muted(), to_egui_color(theme.palette.text_muted));
        assert_eq!(accent(), to_egui_color(theme.palette.accent));
        assert_eq!(overlay(), to_egui_color(theme.palette.overlay));
        assert_eq!(shadow(), to_egui_color(theme.shape.window_shadow.color));
        assert_eq!(log_warn(), to_egui_color(theme.palette.log_warn));
        assert_eq!(log_info(), to_egui_color(theme.palette.log_info));
        assert_eq!(log_debug(), to_egui_color(theme.palette.log_debug));
        assert_eq!(log_trace(), to_egui_color(theme.palette.log_trace));
        assert_eq!(log_error(), to_egui_color(theme.palette.log_error));
        assert_eq!(log_target(), to_egui_color(theme.palette.log_target));
        assert_eq!(log_dim(), to_egui_color(theme.palette.log_dim));
        assert_eq!(log_stripe(), to_egui_color(theme.palette.log_stripe));
    }

    /// The preference's value: a file path (absolute or relative to the state
    /// directory), a bare theme name, or nothing.
    #[test]
    fn the_user_layer_reads_a_preference_value() {
        let state_directory = std::path::Path::new("C:/state");
        assert_eq!(
            UserThemeSelection::from_preference(None, state_directory),
            UserThemeSelection::None
        );
        assert_eq!(
            UserThemeSelection::from_preference(Some("   "), state_directory),
            UserThemeSelection::None
        );
        assert_eq!(
            UserThemeSelection::from_preference(Some("dark"), state_directory),
            UserThemeSelection::LegacyName("dark".to_string())
        );
        assert_eq!(
            UserThemeSelection::from_preference(Some("theme.yaml"), state_directory),
            UserThemeSelection::File(state_directory.join("theme.yaml"))
        );
        assert_eq!(
            UserThemeSelection::from_preference(Some("mine.theme"), state_directory),
            UserThemeSelection::File(state_directory.join("mine.theme"))
        );
        #[cfg(windows)]
        const ABSOLUTE_THEME_PATH: &str = "C:/elsewhere/mine.theme";
        #[cfg(not(windows))]
        const ABSOLUTE_THEME_PATH: &str = "/elsewhere/mine.theme";
        assert_eq!(
            UserThemeSelection::from_preference(Some(ABSOLUTE_THEME_PATH), state_directory),
            UserThemeSelection::File(std::path::PathBuf::from(ABSOLUTE_THEME_PATH))
        );
    }

    /// The layers are applied in order, user first and project last. The
    /// project's value wins where both name the same item, and the user's value
    /// stays where only the user named it.
    #[test]
    fn the_layers_merge_user_then_project() {
        let code_theme = default_theme();
        let user_overrides = pill_ui_theme::ThemeOverrides::from_yaml_str(
            "palette:\n  accent: \"#ff488c\"\n  panel: \"#101820\"\n",
        )
        .expect("user document");
        let project_overrides =
            pill_ui_theme::ThemeOverrides::from_yaml_str("palette:\n  accent: \"#33d17a\"\n")
                .expect("project document");
        let user_layer = ThemeLayerSource::from_user_file("theme.json");
        let project_layer = ThemeLayerSource::from_project_file("editor/editor.theme");

        let theme_merge = merge_layers(
            &code_theme,
            Some((&user_layer, &user_overrides)),
            Some((&project_layer, &project_overrides)),
        );

        assert_eq!(
            theme_merge.theme.palette.accent,
            Rgba::parse("#33d17a").unwrap()
        );
        assert_eq!(
            theme_merge.theme.palette.panel,
            Rgba::parse("#101820").unwrap()
        );
        assert!(theme_merge.refused_layers.is_empty());
        assert_eq!(
            theme_merge.layers,
            vec![
                ThemeLayerSource::code_default(),
                ThemeLayerSource::from_user_file("theme.json"),
                ThemeLayerSource::from_project_file("editor/editor.theme"),
            ]
        );
        assert_eq!(format_layer_names(&theme_merge.layers), "code,user,project");
    }

    /// A layer the merge refuses is named and skipped. The other layer still
    /// applies, and the code default it fell back to is still there.
    #[test]
    fn a_refused_layer_is_skipped_and_named() {
        let code_theme = default_theme();
        let user_overrides =
            pill_ui_theme::ThemeOverrides::from_yaml_str("palette:\n  accent: not-a-colour\n")
                .expect("the document parses; the colour does not");
        let project_overrides =
            pill_ui_theme::ThemeOverrides::from_yaml_str("palette:\n  accent: \"#33d17a\"\n")
                .expect("project document");
        let user_layer = ThemeLayerSource::from_user_file("broken.theme");
        let project_layer = ThemeLayerSource::from_project_file("editor/editor.theme");

        let theme_merge = merge_layers(
            &code_theme,
            Some((&user_layer, &user_overrides)),
            Some((&project_layer, &project_overrides)),
        );

        assert_eq!(
            theme_merge.theme.palette.accent,
            Rgba::parse("#33d17a").unwrap()
        );
        assert_eq!(theme_merge.refused_layers.len(), 1);
        assert_eq!(theme_merge.refused_layers[0].0, ThemeLayer::User);
        assert!(theme_merge.refused_layers[0].1.contains("palette.accent"));
        assert_eq!(theme_merge.layers.len(), 2);
    }

    /// The record follows the layer set. A new generation with the same tokens
    /// still counts as a theme to install, and `apply_current_theme`
    /// re-installs the recorded theme.
    #[test]
    fn the_record_follows_the_layer_set() {
        let _record_guard = lock_theme_record();
        let egui_context = Context::default();
        let theme = default_theme();
        let layers = vec![
            ThemeLayerSource::code_default(),
            ThemeLayerSource::from_user_file("theme.json"),
        ];
        apply_theme(
            &egui_context,
            &theme,
            &layers,
            7,
            &kit::style::ThemeFonts::default(),
        );
        let recorded_generation_and_layers =
            read_resolved_theme(|resolved| (resolved.generation, resolved.layers.clone()));
        assert_eq!(recorded_generation_and_layers.0, 7);
        assert_eq!(recorded_generation_and_layers.1, layers);
        // A second context installs the same record without moving it.
        let popout_context = Context::default();
        apply_current_theme(&popout_context);
        let generation_after_popout = read_resolved_theme(|resolved| resolved.generation);
        assert_eq!(generation_after_popout, 7);
    }

    #[test]
    fn the_tab_underline_width_reads_the_theme_shape() {
        let _record_guard = lock_theme_record();
        let _context = build_themed_context();
        assert_eq!(
            tab_underline_width(),
            default_theme().shape.tab_underline_width
        );
    }

    #[test]
    fn the_built_in_families_are_inter_jetbrains_mono_then_phosphor() {
        let definitions =
            kit::style::font_definitions(&kit::style::ThemeFonts::default(), append_editor_fonts);
        let proportional_font_keys = &definitions.families[&egui::FontFamily::Proportional];
        assert_eq!(
            proportional_font_keys.first().map(String::as_str),
            Some(BODY_FONT_KEY),
            "Inter leads the proportional family"
        );
        let monospace_font_keys = &definitions.families[&egui::FontFamily::Monospace];
        assert_eq!(
            monospace_font_keys.first().map(String::as_str),
            Some(MONOSPACE_FONT_KEY),
            "JetBrains Mono leads the monospace family"
        );
        let duotone_font_keys =
            &definitions.families[&egui::FontFamily::Name(crate::icons::DUOTONE_FAMILY.into())];
        assert_eq!(
            duotone_font_keys.first().map(String::as_str),
            Some(crate::icons::DUOTONE_FONT_KEY),
            "Phosphor's duotone face leads its own family"
        );
        assert!(
            duotone_font_keys
                .iter()
                .any(|font_key| font_key == BODY_FONT_KEY),
            "Inter follows it as the label's fallback"
        );
    }

    /// A theme layer's font leads in each UI family, the editor's own fonts
    /// follow it as the fallback, and an icon family leads with its Phosphor
    /// face. The UI fonts also map the icons' private-use codepoints, so an
    /// icon listed behind them would draw as a letter.
    #[test]
    fn a_theme_font_leads_the_editors_own_families() {
        let theme_fonts = kit::style::ThemeFonts {
            body: Some(vec![0, 1, 2, 3]),
            monospace: Some(vec![4, 5, 6, 7]),
            ..kit::style::ThemeFonts::default()
        };
        let definitions = kit::style::font_definitions(&theme_fonts, append_editor_fonts);

        let proportional_font_keys = &definitions.families[&egui::FontFamily::Proportional];
        assert_eq!(
            proportional_font_keys.first().map(String::as_str),
            Some(kit::style::THEME_BODY_KEY),
            "the theme's body font leads"
        );
        assert_eq!(
            proportional_font_keys.get(1).map(String::as_str),
            Some(BODY_FONT_KEY),
            "Inter is the fallback behind it"
        );
        let monospace_font_keys = &definitions.families[&egui::FontFamily::Monospace];
        assert_eq!(
            monospace_font_keys.first().map(String::as_str),
            Some(kit::style::THEME_MONOSPACE_KEY)
        );
        assert_eq!(
            monospace_font_keys.get(1).map(String::as_str),
            Some(MONOSPACE_FONT_KEY)
        );
        let icon_font_keys =
            &definitions.families[&egui::FontFamily::Name(crate::icons::REGULAR_FAMILY.into())];
        assert_eq!(
            icon_font_keys.first().map(String::as_str),
            Some(crate::icons::REGULAR_FONT_KEY),
            "Phosphor's regular face leads the icon family"
        );
        assert_eq!(
            icon_font_keys.get(1).map(String::as_str),
            Some(kit::style::THEME_BODY_KEY),
            "the theme's body font follows it as the fallback"
        );
    }

    /// The semibold family leads with Inter's variable font at the semibold
    /// weight, then falls back to the proportional family.
    #[test]
    fn the_semibold_family_draws_inter_at_the_semibold_weight() {
        let definitions =
            kit::style::font_definitions(&kit::style::ThemeFonts::default(), append_editor_fonts);

        let semibold_font_keys =
            &definitions.families[&egui::FontFamily::Name(kit::style::SEMIBOLD_FAMILY.into())];
        assert_eq!(
            semibold_font_keys.first().map(String::as_str),
            Some(SEMIBOLD_FONT_KEY)
        );
        assert!(semibold_font_keys
            .iter()
            .any(|font_key| font_key == BODY_FONT_KEY));
        let semibold_face = &definitions.font_data[SEMIBOLD_FONT_KEY];
        assert_eq!(
            semibold_face.tweak.coords,
            egui::epaint::text::VariationCoords::new([(b"wght", SEMIBOLD_WEIGHT)])
        );
    }

    /// The caption has a line only while a session runs, and that line is the
    /// theme's caption accent.
    #[test]
    fn the_caption_line_appears_only_while_a_session_runs() {
        let theme = default_theme();
        let palette = Palette::from_theme(&theme);
        assert_eq!(select_caption_line_color(&theme, RunMode::Editing), None);
        assert_eq!(
            select_caption_line_color(&theme, RunMode::Playing),
            Some(palette.caption_accent)
        );
        // A blue line: it marks a live session, not the editor's own accent.
        assert!(palette.caption_accent.b() > palette.caption_accent.r());
    }

    /// The code default's floating surfaces carry the design board's values:
    /// the half-strength overlay with its faint dark edge, the popup's shadow
    /// and corners, the prompts' backdrop, the toasts' and the viewport
    /// overlays' corners and a menu row's hover fill.
    #[test]
    fn the_default_floating_surfaces_have_the_board_values() {
        let theme = default_theme();
        assert_eq!(theme.palette.overlay, Rgba::with_alpha(26, 26, 29, 128));
        assert_eq!(theme.palette.overlay_border, Rgba::with_alpha(0, 0, 0, 46));
        assert_eq!(theme.shape.menu_corner_radius, 6);
        assert_eq!(
            theme.shape.popup_shadow,
            TokenShadow::new([0, 8], 24, 0, Rgba::with_alpha(0, 0, 0, 115))
        );
        let editor_tokens = &theme.editor;
        assert_eq!(
            editor_tokens.palette.modal_backdrop,
            Rgba::with_alpha(0, 0, 0, 102)
        );
        assert_eq!(editor_tokens.toasts.corner_radius, 6);
        assert_eq!(editor_tokens.scene.overlay_corner_radius, 14);
        assert_eq!(
            editor_tokens.menu_row.fill_hover,
            theme.palette.panel_raised
        );
    }

    /// The named text styles resolve to the design board's sizes and faces:
    /// the label in the proportional face, the entity name, group headings
    /// and axis letters in the SemiBold family.
    #[test]
    fn the_named_text_styles_resolve_to_their_board_faces() {
        let egui_context = egui::Context::default();
        apply_current_theme(&egui_context);
        let style = egui_context.global_style();
        let semibold_family = egui::FontFamily::Name(kit::style::SEMIBOLD_FAMILY.into());
        for (style_name, size, family) in [
            (LABEL_TEXT_STYLE, 12.0, egui::FontFamily::Proportional),
            (ENTITY_NAME_TEXT_STYLE, 14.0, semibold_family.clone()),
            (SECTION_HEADING_TEXT_STYLE, 11.0, semibold_family.clone()),
            (AXIS_LETTER_TEXT_STYLE, 11.0, semibold_family.clone()),
        ] {
            let font = resolve_named_text_style(&style, style_name).resolve(&style);
            assert_eq!(font.size, size, "{style_name}");
            assert_eq!(font.family, family, "{style_name}");
        }
        assert_eq!(
            resolve_named_text_style(&egui::Style::default(), LABEL_TEXT_STYLE),
            egui::TextStyle::Body,
            "a style without the editor's names falls back to the body style"
        );
    }

    /// The Rust cube example's theme file lists every shared theme item, so an
    /// item left at an old default hides a restyled editor in that project.
    /// Only its name and accents may differ from the built-in theme.
    #[test]
    fn the_cube_examples_theme_differs_only_in_its_accent() {
        let theme_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../examples/cube/cube_rust/res/editor/editor.theme");
        let theme_text = std::fs::read_to_string(&theme_path).expect("the cube theme is readable");
        let theme_document: serde_norway::Value =
            serde_norway::from_str(&theme_text).expect("the cube theme is a YAML document");
        let theme_overrides: pill_ui_theme::ThemeOverrides =
            serde_norway::from_value(theme_document["asset"].clone())
                .expect("the cube theme holds theme items");
        let cube_theme = default_theme()
            .merged_with(&theme_overrides)
            .expect("the cube theme's values are valid");
        let mut expected_theme = default_theme();
        expected_theme.name = cube_theme.name.clone();
        expected_theme.palette.accent = cube_theme.palette.accent;
        expected_theme.palette.accent_hot = cube_theme.palette.accent_hot;
        assert_eq!(format!("{cube_theme:#?}"), format!("{expected_theme:#?}"));
    }

    /// The code default's icon sizes are the design board's, with the viewport
    /// toolbar's icon 2 points larger and the tab's icon
    /// included: 16 points over a 12.5 point title.
    #[test]
    fn the_default_icon_sizes_have_the_board_values() {
        let theme = default_theme();
        let icon_metrics = &theme.editor.icons;
        assert_eq!(icon_metrics.header, 15.0);
        assert_eq!(icon_metrics.caret, 12.0);
        assert_eq!(icon_metrics.toolbar, 17.0);
        assert_eq!(icon_metrics.combo_chevron, 10.0);
        assert_eq!(icon_metrics.tag, 8.0);
        let panel_title = &theme.editor.panel_title;
        let tab_title_size = theme.text_styles["button"].size - panel_title.text_size_decrease;
        assert_eq!(tab_title_size, 12.5);
        assert_eq!(tab_title_size + panel_title.icon_size_increase, 16.0);
    }

    /// The code default's heights and gaps are the design board's.
    #[test]
    fn the_default_sizes_have_the_board_values() {
        let theme = default_theme();
        let editor_tokens = &theme.editor;
        assert_eq!(editor_tokens.field.height, 25.0);
        assert_eq!(editor_tokens.metrics.row_height, 31.0);
        assert_eq!(editor_tokens.metrics.list_row_height, 28.0);
        assert_eq!(editor_tokens.metrics.list_row_gap, 1.0);
        assert_eq!(editor_tokens.metrics.tool_row_height, 30.0);
        assert_eq!(editor_tokens.metrics.label_column_min_width, 84.0);
        assert_eq!(editor_tokens.metrics.icon_label_gap, 6.0);
        assert_eq!(editor_tokens.section.header_height, 28.0);
        assert_eq!(editor_tokens.menu_row.height, 24.0);
        assert_eq!(editor_tokens.menu_row.gap, 2.0);
        assert_eq!(editor_tokens.icon_button.size, 22.0);
        assert_eq!(editor_tokens.icon_button.row_size, 20.0);
        assert_eq!(editor_tokens.toolbar.item_height, 27.0);
        assert_eq!(editor_tokens.toolbar.margin, 8.0);
        assert_eq!(editor_tokens.assets.tree_first_indent, 8.0);
        assert_eq!(editor_tokens.assets.tree_indent, 16.0);
        assert_eq!(editor_tokens.panel_title.icon_gap, 6.0);
        assert_eq!(theme.spacing.menu_margin, 4.0);
        assert_eq!(theme.spacing.window_margin, 10.0);
    }

    /// A list row scope makes egui's selectable row the list row's height,
    /// and a tool row is the tool row's height.
    #[test]
    fn a_list_row_and_a_tool_row_take_their_heights() {
        let egui_context = egui::Context::default();
        apply_current_theme(&egui_context);
        let mut list_row_rect = egui::Rect::NOTHING;
        let mut tool_row_rect = egui::Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                list_row_rect =
                    draw_in_list_row_style(ui, |ui| ui.selectable_label(false, "folder").rect);
                tool_row_rect = ui
                    .scope(|ui| draw_tool_row(ui, |ui| ui.label("12 entries")))
                    .response
                    .rect;
            });
        });
        frame_output.textures_delta.clear();
        assert_eq!(list_row_rect.height(), editor_metrics().list_row_height);
        assert_eq!(tool_row_rect.height(), editor_metrics().tool_row_height);
    }

    /// The egui style the code default builds, before any kind's look.
    fn build_shared_style() -> egui::Style {
        kit::style::build_style(&default_theme(), &egui::Style::default())
    }

    /// The field look writes each state's token fill, border, text and
    /// corners, the text box's fill, a selection stroke without a width and
    /// the field's height.
    #[test]
    fn the_field_look_writes_the_field_tokens() {
        let field = default_theme().editor.field;
        let mut field_style = build_shared_style();
        apply_field_style(&mut field_style, &field);
        let widgets = &field_style.visuals.widgets;
        assert_eq!(widgets.inactive.weak_bg_fill, to_egui_color(field.fill));
        assert_eq!(widgets.inactive.bg_stroke, egui::Stroke::NONE);
        assert_eq!(widgets.inactive.fg_stroke.color, to_egui_color(field.text));
        assert_eq!(
            widgets.hovered.weak_bg_fill,
            to_egui_color(field.fill_hover)
        );
        assert_eq!(
            widgets.hovered.bg_stroke,
            egui::Stroke::new(field.border_width, to_egui_color(field.border_hover))
        );
        assert_eq!(
            widgets.hovered.fg_stroke.color,
            to_egui_color(field.text_hover)
        );
        assert_eq!(
            widgets.active.weak_bg_fill,
            to_egui_color(field.fill_active)
        );
        assert_eq!(
            widgets.open.bg_stroke.color,
            to_egui_color(field.border_open)
        );
        assert_eq!(
            widgets.inactive.corner_radius,
            egui::CornerRadius::same(field.corner_radius)
        );
        assert_eq!(
            field_style.visuals.text_edit_bg_color,
            Some(to_egui_color(field.fill))
        );
        assert_eq!(
            field_style.visuals.selection.stroke,
            egui::Stroke::new(0.0, to_egui_color(field.text_hover))
        );
        assert_eq!(field_style.spacing.interact_size.y, field.height);
    }

    /// A check box keeps its resting fills while it is clear and its ticked
    /// fill in every state while it is ticked; its border follows the pointer
    /// either way.
    #[test]
    fn a_ticked_check_box_keeps_its_ticked_fill() {
        let check_box = default_theme().editor.check_box;
        let mut clear_style = build_shared_style();
        apply_check_box_style(&mut clear_style, &check_box, false);
        let clear_widgets = &clear_style.visuals.widgets;
        assert_eq!(
            clear_widgets.inactive.bg_fill,
            to_egui_color(check_box.fill)
        );
        assert_eq!(
            clear_widgets.hovered.bg_fill,
            to_egui_color(check_box.fill_hover)
        );

        let mut ticked_style = build_shared_style();
        apply_check_box_style(&mut ticked_style, &check_box, true);
        let ticked_widgets = &ticked_style.visuals.widgets;
        for widget_state in [
            &ticked_widgets.inactive,
            &ticked_widgets.hovered,
            &ticked_widgets.active,
        ] {
            assert_eq!(widget_state.bg_fill, to_egui_color(check_box.fill_checked));
        }
        assert_eq!(
            ticked_widgets.hovered.bg_stroke.color,
            to_egui_color(check_box.border_hover)
        );
        assert_eq!(ticked_style.spacing.icon_width, check_box.size);
    }

    /// The editor's menu style is egui's own menu style with the menu row's
    /// fills, text, height and gap written over it.
    #[test]
    fn the_editor_menu_style_writes_the_menu_row_tokens() {
        let menu_row = default_theme().editor.menu_row;
        let mut menu_style = build_shared_style();
        egui::containers::menu::menu_style(&mut menu_style);
        let mut editor_menu_style = build_shared_style();
        let _record_guard = lock_theme_record();
        build_themed_context();
        apply_editor_menu_style(&mut editor_menu_style);
        let widgets = &editor_menu_style.visuals.widgets;
        assert_eq!(
            widgets.inactive.weak_bg_fill,
            menu_style.visuals.widgets.inactive.weak_bg_fill
        );
        assert_eq!(
            widgets.hovered.weak_bg_fill,
            to_egui_color(menu_row.fill_hover)
        );
        assert_eq!(
            widgets.hovered.fg_stroke.color,
            to_egui_color(menu_row.text_hover)
        );
        assert_eq!(editor_menu_style.spacing.interact_size.y, menu_row.height);
        assert_eq!(editor_menu_style.spacing.item_spacing.y, menu_row.gap);
    }

    /// A `.theme` document that changes the field's fill changes the field
    /// alone: a button, which keeps the shared widget states, and a check box
    /// keep their fill.
    #[test]
    fn a_field_override_changes_only_the_field() {
        let mut theme = default_theme();
        let overrides: pill_ui_theme::EditorTokensOverrides =
            serde_json::from_value(serde_json::json!({"field": {"fill": "#ff0000"}})).unwrap();
        theme.editor.merge_overrides(&overrides).unwrap();
        let button_style = kit::style::build_style(&theme, &egui::Style::default());

        let mut field_style = button_style.clone();
        apply_field_style(&mut field_style, &theme.editor.field);
        let red = to_egui_color(Rgba::rgb(255, 0, 0));
        assert_eq!(field_style.visuals.widgets.inactive.weak_bg_fill, red);
        assert_eq!(field_style.visuals.text_edit_bg_color, Some(red));

        let shared_style = build_shared_style();
        assert_eq!(button_style.visuals, shared_style.visuals);
        assert_eq!(button_style.spacing, shared_style.spacing);
        let mut check_box_style = button_style.clone();
        apply_check_box_style(&mut check_box_style, &theme.editor.check_box, false);
        assert_eq!(
            check_box_style.visuals.widgets.inactive.bg_fill,
            to_egui_color(default_theme().editor.check_box.fill)
        );
    }

    /// The gallery's preview state fixes the field and check-box looks
    /// whatever the pointer does: `Hovered` puts the hover look on every
    /// state, `Active` the pressed look, `Invalid` the danger border.
    #[test]
    fn the_preview_state_fixes_the_field_and_check_box_look() {
        let _record_guard = lock_theme_record();
        let _context = build_themed_context();
        let field = default_theme().editor.field;
        let check_box = default_theme().editor.check_box;
        let mut field_style = egui::Style::default();
        crate::preview::draw_in_preview_state(PreviewState::Hovered, || {
            apply_field_style(&mut field_style, &field)
        });
        assert_eq!(
            field_style.visuals.widgets.inactive.weak_bg_fill,
            to_egui_color(field.fill_hover)
        );
        assert_eq!(
            field_style.visuals.text_edit_bg_color,
            Some(to_egui_color(field.fill_hover))
        );

        let mut active_style = egui::Style::default();
        crate::preview::draw_in_preview_state(PreviewState::Active, || {
            apply_field_style(&mut active_style, &field)
        });
        assert_eq!(
            active_style.visuals.widgets.hovered.weak_bg_fill,
            to_egui_color(field.fill_active)
        );
        assert_eq!(
            active_style.visuals.widgets.inactive.bg_stroke.color,
            to_egui_color(field.border_active)
        );

        let mut invalid_style = egui::Style::default();
        crate::preview::draw_in_preview_state(PreviewState::Invalid, || {
            apply_field_style(&mut invalid_style, &field)
        });
        assert_eq!(
            invalid_style.visuals.widgets.inactive.bg_stroke.color,
            danger()
        );
        assert_eq!(
            invalid_style.visuals.widgets.hovered.bg_stroke.color,
            danger()
        );

        let mut check_box_style = egui::Style::default();
        crate::preview::draw_in_preview_state(PreviewState::Hovered, || {
            apply_check_box_style(&mut check_box_style, &check_box, false)
        });
        assert_eq!(
            check_box_style.visuals.widgets.inactive.bg_fill,
            to_egui_color(check_box.fill_hover)
        );
    }

    /// A border colour with zero alpha is no border, width included, so a
    /// state without an outline keeps egui's inner margin.
    #[test]
    fn a_transparent_border_is_no_border() {
        assert_eq!(
            build_border_stroke(1.0, Rgba::with_alpha(10, 20, 30, 0)),
            egui::Stroke::NONE
        );
        assert_eq!(
            build_border_stroke(1.0, Rgba::rgb(10, 20, 30)),
            egui::Stroke::new(1.0, to_egui_color(Rgba::rgb(10, 20, 30)))
        );
    }

    /// A scope's look reaches only what it adds: the `Ui` has its own style
    /// back afterwards.
    #[test]
    fn a_scope_gives_the_ui_its_style_back() {
        let _record_guard = lock_theme_record();
        let egui_context = build_themed_context();
        let mut inside_fill = None;
        let mut after_fill = None;
        let mut theme = default_theme();
        theme.editor.field.fill = Rgba::rgb(255, 0, 0);
        apply_theme(
            &egui_context,
            &theme,
            &[ThemeLayerSource::code_default()],
            2,
            &kit::style::ThemeFonts::default(),
        );
        let context_fill = egui_context
            .global_style()
            .visuals
            .widgets
            .inactive
            .weak_bg_fill;
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            draw_in_field_style(ui, |ui| {
                inside_fill = Some(ui.visuals().widgets.inactive.weak_bg_fill);
            });
            after_fill = Some(ui.visuals().widgets.inactive.weak_bg_fill);
        });
        frame_output.textures_delta.clear();
        // The record is shared, so the code default goes back before the
        // checks can fail.
        build_themed_context();
        assert_eq!(inside_fill, Some(to_egui_color(Rgba::rgb(255, 0, 0))));
        assert_eq!(after_fill, Some(context_fill));
    }

    /// A linear scene colour converts to the sRGB colour egui paints with and
    /// back inside one step's rounding, so the marquee and the scene marks
    /// agree on the selection orange.
    #[test]
    fn a_linear_scene_colour_round_trips_through_egui() {
        let selection_color = pill_renderer_api::editor::SELECTION_COLOR;
        let painted_color = from_linear_color(selection_color);
        let round_tripped_color = to_linear_color(painted_color);
        for channel_index in 0..4 {
            assert!(
                (round_tripped_color[channel_index] - selection_color[channel_index]).abs() < 0.01,
                "channel {channel_index} round-tripped to {} from {}",
                round_tripped_color[channel_index],
                selection_color[channel_index]
            );
        }
    }
}
