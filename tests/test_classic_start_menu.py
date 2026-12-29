#!/usr/bin/env python3
"""Regression contracts for Melania's real Start layout with Linux shortcuts.

These source checks complement, never replace, the nested-Wayland visual smoke.
"""
import re
import unittest
from pathlib import Path

ROOT=Path(__file__).resolve().parents[1]
PANEL=(ROOT/"melania-panel/src/main.rs").read_text(encoding="utf-8")
CSS=(ROOT/"melania-panel/assets/panel.css").read_text(encoding="utf-8")

class ClassicStartLayout(unittest.TestCase):
    def test_start_is_attached_to_real_taskbar(self):
        self.assertIn('make_surface(app,Layer::Top,&[Edge::Bottom,Edge::Left,Edge::Right],0,52,0,"melania-panel",52)',PANEL)
        self.assertIn('w.set_margin(Edge::Bottom,6);',PANEL)
        self.assertNotIn('w.set_margin(Edge::Bottom,60);',PANEL)
        self.assertIn('melania-start-panel {',CSS)
        self.assertIn('border-radius: 15px 15px 3px 3px;',CSS)

    def test_start_search_and_catalog_replace_the_right_column(self):
        start=PANEL.split("fn start_window(",1)[1].split("/// Work on D-Bus",1)[0]
        self.assertIn('root.append(&query);',start)
        self.assertLess(start.index('root.append(&query);'),start.index('root.append(&layout);'))
        self.assertNotIn('columns.append(&right)',start)
        self.assertNotIn('footer.append(&query);',start)
        self.assertIn('],570,530,0,"melania-start",0)',start)
        self.assertIn('root.first_child()?.downcast::<Entry>().ok()',PANEL)
        self.assertIn('icon_row("Tutte le app","view-grid-symbolic","melania-launcher-nav-item")',start)
        self.assertIn('icon_row("Preferiti","melania-start-favorites","melania-launcher-nav-item")',start)
        self.assertLess(start.index('layout.append(&nav);'),start.index('layout.append(&body);'))
        self.assertIn('target.set_visible_child_name(if typed || !search_pref.get()',start)
        self.assertIn('reopened.set_visible_child_name("catalog");',start)
        self.assertIn('start_favorites::CATEGORIES.iter().enumerate().skip(1)',start)
        self.assertIn('nav.append(&category_scroll);',start)
        self.assertIn('mask & (1usize<<filter)!=0',start)
        self.assertNotIn('gtk::DropDown::from_strings(start_favorites::CATEGORIES)',start)
        self.assertIn('desktop.categories()',PANEL)
        self.assertIn('xdg_shortcut_directory(kind)',start)
        self.assertIn('app_command("melania-settings").and_then(|mut cmd|cmd.arg(page).spawn())',start)
        launcher=PANEL.split("fn app_command(",1)[1].split("fn run(",1)[0]
        self.assertIn('return Ok(Command::new(program))',launcher)
        self.assertIn('MELANIA_QEMU_GTK_SETTINGS_PAYLOAD',launcher)
        self.assertIn('metadata.uid()!=0',launcher)

    def test_category_icons_keep_distinct_fallbacks_without_other_icon_themes(self):
        for name,asset in [
            ("applications-accessories","applications-accessories"),
            ("applications-development","utilities-terminal"),
            ("applications-internet","applications-internet"),
            ("applications-system","applications-system"),
            ("preferences-system","preferences-system"),
        ]:
            self.assertIn(f'"{name}" => include_bytes!("../../branding/Melania/64x64/apps/{asset}.png")',PANEL)
        self.assertIn('let is_category=class=="melania-launcher-nav-item";',PANEL)
        self.assertIn('packaged_core_app_icon(icon_name).unwrap_or_else',PANEL)

    def test_favorites_are_launchable_reorderable_and_bounded(self):
        model=(ROOT/"melania-panel/src/start_favorites.rs").read_text()
        self.assertIn('pub const LIMIT:usize=8;',model)
        self.assertIn('valid_id(id)',model)
        self.assertIn('.mode(0o600)',model)
        self.assertIn('fs::rename(&temp,&path)',model)
        self.assertIn('grid.attach(&tile,(i%3) as i32,(i/3) as i32,1,1)',PANEL)
        self.assertIn('start_favorites::move_by(&mut next,&id,offset)',PANEL)
        self.assertIn('gdk::Key::F10 && mods.contains(gdk::ModifierType::SHIFT_MASK)',PANEL)

    def test_icon_only_power_keeps_session_guards(self):
        self.assertNotIn('melania-account-orb',PANEL+CSS)
        self.assertIn('fn session_power_glyph(',PANEL)
        self.assertIn('drawing.set_draw_func(',PANEL)
        self.assertNotIn('power.set_icon_name("system-shutdown-symbolic");',PANEL)
        self.assertNotIn('Button::with_label("Spegni")',PANEL)
        self.assertIn('for action in session_actions::Action::ALL',PANEL)
        self.assertIn('session_actions::availability(action)',PANEL)
        self.assertIn('choice.connect_clicked(move |_| confirm_session_action(&owner,action))',PANEL)
        self.assertIn('more.set_child(Some(&session_power_glyph(light_controls)))',PANEL)
        self.assertIn('footer.append(&more);',PANEL)
        self.assertNotIn('power.connect_clicked',PANEL)
        self.assertIn('menubutton.melania-power-icon-button > button',CSS)

    def test_footer_uses_only_the_settings_glyph_as_an_app_shortcut(self):
        self.assertIn('settings.add_css_class("melania-start-settings-button");',PANEL)
        self.assertIn('settings.set_child(Some(&settings_icon));',PANEL)
        self.assertIn('let settings_icon=start_settings_gear();',PANEL)
        gear=PANEL.split('fn start_settings_gear()',1)[1].split('fn confirm_session_action',1)[0]
        self.assertIn('let teeth=[',gear)
        self.assertIn('cr.arc(48.0,49.0,13.0',gear)
        self.assertNotIn('Image::from_icon_name',gear)
        style=CSS.split("button.melania-start-settings-button {",1)[1].split("}",1)[0]
        self.assertIn("background: transparent;",style)
        self.assertIn("background-image: none;",style)
        self.assertIn("box-shadow: none;",style)
        self.assertIn("button.melania-start-settings-button:focus-visible",CSS)
        self.assertIn('footer.append(&settings);',PANEL)
        self.assertIn('footer.append(&more);',PANEL)
        self.assertNotIn('footer.append(&account);',PANEL)
        self.assertNotIn('for app in START_BUILTINS {footer.append',PANEL)
        self.assertIn('.melania-start-panel.melania-launcher .melania-start-footer',CSS)

    def test_profile_tile_straddles_header_and_opens_local_user_settings(self):
        self.assertIn('root.set_margin_top(30);',PANEL)
        self.assertIn('account.set_size_request(60,60);',PANEL)
        self.assertIn('account.set_valign(gtk::Align::Start);',PANEL)
        self.assertIn('account.set_margin_end(22);',PANEL)
        self.assertIn('query.set_halign(gtk::Align::Fill);',PANEL)
        self.assertIn('query.set_hexpand(true);',PANEL)
        self.assertIn('query.set_margin_end(90);',PANEL)
        self.assertIn('min-width: 190px;',CSS)
        self.assertIn('caption.set_max_width_chars(if is_category {23}else{36});',PANEL)
        self.assertIn('w.child()?.downcast::<gtk::Overlay>().ok()?',PANEL)
        self.assertIn('overlay.add_overlay(&account);',PANEL)
        self.assertIn('app_command("melania-settings").and_then(|mut cmd|cmd.arg("account").spawn())',PANEL)
        self.assertIn('glib::home_dir().join(".face")',PANEL)
        self.assertIn('Image::from_icon_name("avatar-default-symbolic")',PANEL)
        self.assertIn('window.melania-start-surface {\n  background: transparent;',CSS)

    def test_keyboard_toggle_and_instant_search_are_wired_to_compositor(self):
        COMPOSITOR=(ROOT/"melania-compositor/src/main.rs").read_text(encoding="utf-8")
        CONTROL=(ROOT/"melania-control/src/lib.rs").read_text(encoding="utf-8")
        self.assertIn('w.set_keyboard_mode(KeyboardMode::Exclusive)',PANEL)
        self.assertIn('w.connect_map(move |surface| { fit_start_surface(surface); let _=mapped_search.grab_focus(); });',PANEL)
        self.assertIn('glib::idle_add_local_once',PANEL)
        self.assertIn('install_start_hotkey_listener(app,&start,&quick,&notifications,&calendar);',PANEL)
        self.assertIn('socket.recv(&mut packet)',PANEL)
        self.assertIn('b"TOGGLE_START"',PANEL)
        self.assertIn('KEY_Super_L',COMPOSITOR)
        self.assertIn('KEY_Super_R',COMPOSITOR)
        self.assertIn('super_pressed_alone',COMPOSITOR)
        self.assertIn('state.refresh_start_focus();',COMPOSITOR)
        self.assertIn('socket.send_to(b"TOGGLE_START",&destination)',COMPOSITOR)
        self.assertIn('pub fn start_toggle_socket_path(control: &Path)',CONTROL)
        self.assertIn('const START_HIDE_OFFSET: i32 = -4000;',PANEL)
        self.assertIn('w.set_margin(Edge::Left,START_HIDE_OFFSET);',PANEL)
        self.assertIn('w.set_opacity(0.0);',PANEL)
        self.assertIn('w.set_opacity(1.0);',PANEL)
        self.assertIn('w.has_css_class("melania-start-concealed")',PANEL)
        self.assertIn('if geometry.loc.x+geometry.size.w<=0',COMPOSITOR)
        self.assertIn('hide_start_surface(&sm);',PANEL)
        self.assertNotIn('menu.set_visible(false);',PANEL[PANEL.index('fn start_window('):PANEL.index('fn binary(')])

    def test_recents_are_optional(self):
        self.assertIn('filter==start_favorites::RECENT_CATEGORY',PANEL)
        self.assertIn('body.set_visible_child_name("catalog");',PANEL)
        self.assertNotIn('home.append(&recent_list);',PANEL)

if __name__=="__main__":
    unittest.main(verbosity=2)
