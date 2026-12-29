"""Regression guards for the real GTK monitor path and control layout."""
import pathlib
import unittest

ROOT=pathlib.Path(__file__).resolve().parents[1]
UI=(ROOT/"melania-files/src/main.rs").read_text()
CSS=(ROOT/"melania-files/assets/style.css").read_text()


class FilesMonitorStability(unittest.TestCase):
    def test_monitor_does_not_clear_tiles_before_scanning(self):
        monitor=UI.split("fn watch_directory(",1)[1].split("fn mount_write_state",1)[0]
        self.assertIn("refresh_from_monitor(&update);",monitor)
        self.assertNotIn("refresh(&update);",monitor)
        scan=UI.split("fn refresh_from_monitor(",1)[1].split("fn detach_child_popovers(",1)[0]
        self.assertIn("monitor_only:true",scan)
        self.assertIn("generation:browser.listing_generation.get()",scan)
        self.assertNotIn("tile_buttons.borrow_mut().clear()",scan)
        self.assertNotIn("thumbnail_cancel.borrow_mut().take()",scan)

    def test_metadata_refresh_keeps_tiles_selection_media_and_scroll(self):
        apply=UI.split("fn apply_monitor_listing(",1)[1].split("fn refresh(browser:",1)[0]
        unchanged=apply.split("// Genuine additions/removals",1)[0]
        self.assertIn("same_tile_layout",unchanged)
        self.assertIn("size.set_text(&size_text)",unchanged)
        self.assertIn("date.set_text(&date_text)",unchanged)
        for marker in ("tile_buttons.borrow_mut().clear()", "selected_paths.borrow_mut().clear()",
                       "media_preview.clear()", "folder_hover.hide()", "adjustment.set_value("):
            self.assertNotIn(marker,unchanged)
        self.assertIn("browser.selected_paths.borrow_mut().retain",apply)
        self.assertIn("browser.pending_scroll.set(browser.adjustment.value())",apply)

    def test_real_changes_and_drag_are_coalesced(self):
        self.assertIn("browser.file_drag_active.get()",UI)
        self.assertIn("browser.rendering_listing.get()",UI)
        self.assertIn("state.file_drag_active.set(false)",UI)
        self.assertIn("if state.monitor_dirty.get(){refresh_from_monitor(&state);}",UI)
        self.assertIn("browser.listing_generation.set(browser.listing_generation.get().wrapping_add(1))",UI)
        self.assertIn("a.path==b.path&&a.name==b.name&&a.is_directory==b.is_directory",UI)
        self.assertIn("a.size==b.size&&a.modified==b.modified",UI)

    def test_manual_popovers_detached_before_widgets_removed(self):
        self.assertIn("if popover.parent().is_some(){popover.unparent();}",UI)
        self.assertIn("detach_tile_popovers(browser);\n    browser.tile_buttons.borrow_mut().clear();",UI)
        self.assertIn("detach_tile_popovers(&closing);",UI)
        self.assertIn("detach_child_popovers(&heading);\n        strip.remove",UI)

    def test_responsive_view_and_fixed_commands(self):
        self.assertIn("let view_choices=FlowBox::new()",UI)
        self.assertIn("view_scroll.set_policy(gtk::PolicyType::Never,gtk::PolicyType::Automatic)",UI)
        self.assertIn("command_row.append(&actions_scroll)",UI)
        for widget in ("&sort_menu","&view_menu","drawer.toggle()","&more_menu"):
            self.assertIn(f"command_end.append({widget})",UI)

    def test_trash_uses_the_same_theme_and_safe_restore(self):
        trash=(ROOT/"melania-files/src/trash_tab.rs").read_text()
        self.assertIn('place_stack.add_named(&trash,Some("trash"))',UI)
        self.assertIn('show_trash(&trash_browser,true)',UI)
        self.assertIn('files-win11-navigation',trash)
        self.assertIn('files-win11-commandbar',trash)
        self.assertIn('super::apply_files_view_layout',trash)
        self.assertIn('source.move_(&gio::File::for_path(original),gio::FileCopyFlags::NONE',trash)
        self.assertIn('original_path(&live).as_ref()!=Some(original)',trash)
        self.assertNotIn('OVERWRITE',trash)
        self.assertNotIn('remove_file(',trash)
        self.assertNotIn('gtk::Window::builder',trash)
        self.assertNotIn('attach_drag(',trash)
        self.assertIn('.files-place-active',CSS)



if __name__=="__main__":
    unittest.main()
