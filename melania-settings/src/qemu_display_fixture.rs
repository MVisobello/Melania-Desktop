//! Test-only GTK driver for the native compositor's real display endpoint.
//! Xvfb hosts Settings so it does not add a third Wayland fixture window.
use gtk::{glib, prelude::*, Box as GtkBox, Button, DropDown, Orientation, StringList, Widget};
use melania_control::display_mode::{request, ModeCommand, ModeReply, MODE_SOCKET_ENV};
use std::{path::PathBuf, time::{Duration, Instant}};

fn find<T: IsA<Widget>>(host: &Widget, matches: &impl Fn(&T) -> bool) -> Option<T> {
    if let Ok(widget) = host.clone().downcast::<T>() {
        if matches(&widget) {
            return Some(widget);
        }
    }
    let mut child = host.first_child();
    while let Some(widget) = child {
        if let Some(found) = find(&widget, matches) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn spin(stage: &str, ready: impl FnMut() -> bool) {
    spin_for(stage,Duration::from_secs(12),ready);
}

fn spin_for(stage: &str, timeout:Duration, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    let context = glib::MainContext::default();
    while Instant::now() < deadline {
        for _ in 0..32 {
            if !context.iteration(false) {
                break;
            }
        }
        if ready() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("native Settings fixture: {stage}");
}

fn model(picker: &DropDown) -> Option<StringList> {
    picker.model()?.downcast().ok()
}

// Parse the exact user-visible row; do not infer a rate from its size.
fn timing_label(label:&str)->Option<(u32,u32,u32)> {
    let (size,rate)=label.strip_suffix(" Hz")?.split_once(" · ")?;
    let (width,height)=size.split_once(" × ")?;
    let (whole,fraction)=rate.split_once(',').unwrap_or((rate,""));
    if fraction.len()>3 {return None;}
    let whole=whole.parse::<u32>().ok()?;
    let milli=format!("{fraction:0<3}").parse::<u32>().ok()?;
    Some((width.parse().ok()?,height.parse().ok()?,whole.checked_mul(1000)?.checked_add(milli)?))
}

#[test]
fn secondary_selection_reads_exact_modelines_from_settings_labels() {
    assert_eq!(timing_label("800 × 600 · 60,317 Hz"),Some((800,600,60317)));
    assert_eq!(timing_label("640 × 480 · 60 Hz"),Some((640,480,60000)));
    assert_eq!(timing_label("1024 × 768 · 60,004 Hz (attuale)"),None);
    assert_eq!(timing_label("1280 × 800 · 60,1111 Hz"),None);
}

#[test]
#[ignore = "requires Xvfb, the real two-head QEMU worker and its private socket"]
fn gtk_settings_keeps_live_native_display() {
    assert_eq!(
        std::env::var("MELANIA_QEMU_GTK_DISPLAY_FIXTURE").as_deref(),
        Ok("YES_DISPOSABLE_QEMU")
    );
    let path = PathBuf::from(std::env::var_os(MODE_SOCKET_ENV).unwrap());
    let log = PathBuf::from(std::env::var_os("MELANIA_QEMU_GTK_DISPLAY_SERVER_LOG").unwrap());
    let saw = |marker: &str| {
        std::fs::read_to_string(&log).is_ok_and(|text| text.lines().any(|line| line == marker))
    };
    gtk::init().unwrap();
    let window = gtk::Window::new();
    window.set_default_size(530, 420);
    let page = GtkBox::new(Orientation::Vertical, 8);
    window.set_child(Some(&page));
    super::display_catalog::append_native_modes(&page);
    super::display_preview::append_mode_preview(&page);
    window.present();
    let root = page.upcast::<Widget>();
    let dropdown = |tip| find::<DropDown>(&root, &|d| d.tooltip_text().as_deref() == Some(tip)).unwrap();
    let button = |label| find::<Button>(&root, &|b| b.label().as_deref() == Some(label)).unwrap();
    let head = dropdown("Monitor");
    let mode = dropdown("Risoluzione e frequenza del monitor");
    let apply = button("Prova per 50 secondi");
    let keep = button("Mantieni");
    let revert = button("Ripristina");

    let loaded = || mode.is_mapped() && mode.is_sensitive() && model(&mode).is_some_and(|m| m.n_items() > 0);
    let (current_prefix, side) = match std::env::var("MELANIA_QEMU_GTK_DISPLAY_FIXTURE_OUTPUT").as_deref() {
        Ok("secondary") => ("1024 × 768 · ", "secondary"),
        Ok("half-turn") => ("1024 × 768 · ", "half-turn"),
        Ok("primary") => ("1280 × 800 · ", "primary"),
        _ => panic!("missing scoped fixture output"),
    };
    let correct_head = || {
        loaded() && model(&mode).and_then(|m| m.string(mode.selected()))
            .is_some_and(|label| label.starts_with(current_prefix) && label.ends_with("(attuale)"))
    };
    spin("two heads and the first catalog are visible", || {
        loaded() && model(&head).is_some_and(|m| m.n_items() == 2)
    });
    if !correct_head() {
        head.set_selected(1);
        spin("the actual chosen display timing is visible", correct_head);
    }

    if std::env::var("MELANIA_QEMU_IDLE_CATALOG").as_deref()==Ok("YES_DISPOSABLE_QEMU") {
        assert_eq!(request(&path, ModeCommand::Status).unwrap(),ModeReply::Idle);
        assert!(correct_head() && !apply.is_sensitive() && !keep.is_mapped() && !revert.is_mapped());
        spin("12 ordinary frames present while Settings remains idle", ||
            saw("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=12 generation=12"));
        assert_eq!(request(&path, ModeCommand::Status).unwrap(),ModeReply::Idle);
        assert!(!keep.is_mapped() && !revert.is_mapped());
        println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_IDLE_OBSERVED=true");
        window.close();
        return;
    }
    if side=="half-turn" {
        use melania_control::display_catalog::{self,CatalogCommand,CatalogReply,Orientation};
        let settlement=match std::env::var("MELANIA_QEMU_LATE_PREVIEW").as_deref() {
            Ok("REARM_AFTER_REVERT")=>"revert",
            Ok("HALF_TURN_KEEP")=>"keep",
            Ok("HALF_TURN_EXPIRES")=>"expire",
            _=>panic!("missing isolated half-turn settlement"),
        };
        let portrait=match std::env::var("MELANIA_QEMU_LIVE_PORTRAIT_DEGREES").as_deref() {
            Err(std::env::VarError::NotPresent)=>None,
            Ok("90")=>Some("90°"),
            Ok("270")=>Some("270°"),
            _=>panic!("invalid isolated portrait angle"),
        };
        let rotation=dropdown("Orientamento del monitor");
        spin("right head shows only usable orientations",||rotation.is_mapped() &&
            model(&rotation).and_then(|list|list.string(rotation.selected())).as_deref()==Some("Normale"));
        let list=model(&rotation).unwrap();
        assert_eq!(list.n_items(),if portrait.is_some() {3}else{2});
        let turn=(0..list.n_items()).find(|index|list.string(*index).as_deref()==Some(portrait.unwrap_or("180°"))).unwrap();
        let original_mode=mode.selected();
        let label=model(&head).and_then(|list|list.string(head.selected())).unwrap();
        let connector=label.rsplit_once(' ').unwrap().1.parse::<u32>().unwrap();
        let CatalogReply::Catalog{revision,heads:2}=display_catalog::request(&path,CatalogCommand::List).unwrap()
            else {panic!("missing scoped orientation catalog");};
        assert_eq!(display_catalog::request(&path,CatalogCommand::CurrentOrientation{revision,connector}).unwrap(),
            CatalogReply::CurrentOrientation{revision,connector,orientation:Orientation::Normal});
        rotation.set_selected(turn);
        spin("only the chosen orientation can be tried",||apply.is_sensitive() && mode.selected()==original_mode);
        spin("four normal scanouts finish before Settings issues its request",||
            saw("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=4 generation=4"));
        println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_SELECTED={side}");
        println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_REQUEST_AFTER_FOUR_ACKS=true");
        apply.emit_clicked();
        println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_TRY=true");
        spin("the actual rotated output presents new frames before settlement",||
            keep.is_mapped() && revert.is_sensitive() && saw("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=10 crtcs=2"));
        let ModeReply::Preview{generation,remaining_ms}=request(&path, ModeCommand::Status).unwrap()
            else {panic!("missing active 50-second orientation preview");};
        assert_eq!(generation,revision);
        assert!((1..=50_000).contains(&remaining_ms));
        if settlement=="keep" {
            keep.emit_clicked();
            spin("both actual fronts adopted before the native session keeps rendering",||
                !keep.is_mapped() && saw("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_ADOPTED_CRTCS=2"));
            assert_eq!(request(&path, ModeCommand::Status).unwrap(),ModeReply::Idle);
            assert_eq!(request(&path, ModeCommand::Keep(revision)).unwrap(),ModeReply::Rejected);
            assert_eq!(request(&path, ModeCommand::Revert(revision)).unwrap(),ModeReply::Rejected);
            println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_KEEP=true");
            println!("MELANIA_QEMU_GTK_NATIVE_HALF_TURN_KEPT=true");
            window.close();
            return;
        }
        let wait=if settlement=="revert" {
            revert.emit_clicked();
            Duration::from_secs(12)
        } else {
            // No decision is sent. Give the worker its actual remaining
            // monotonic confirmation time, then a short settlement budget.
            Duration::from_millis(remaining_ms)+Duration::from_secs(8)
        };
        spin_for("original orientation restored and the display catalog reopened",wait,||
            saw("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_SCENE_REPAINTED_CRTCS=2") &&
            std::fs::read_to_string(&log).is_ok_and(|text|text.lines().any(|line|
                line.starts_with("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_CATALOG_REARMED "))));
        let CatalogReply::Catalog{revision:restored,heads:2}=display_catalog::request(&path,CatalogCommand::List).unwrap()
            else {panic!("missing restored orientation catalog");};
        assert!(restored>revision);
        assert_eq!(display_catalog::request(&path,CatalogCommand::CurrentOrientation{revision,connector}).unwrap(),
            CatalogReply::Rejected);
        assert_eq!(display_catalog::request(&path,CatalogCommand::CurrentOrientation{revision:restored,connector}).unwrap(),
            CatalogReply::CurrentOrientation{revision:restored,connector,orientation:Orientation::Normal});
        println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_REARMED=true");
        if settlement=="expire" {
            assert_eq!(request(&path, ModeCommand::Keep(revision)).unwrap(),ModeReply::Rejected);
            println!("MELANIA_QEMU_GTK_NATIVE_HALF_TURN_EXPIRED=true");
        } else {
            println!("MELANIA_QEMU_GTK_NATIVE_HALF_TURN_REVERTED=true");
        }
        window.close();
        return;
    }
    let rows = model(&mode).unwrap();
    let mut available=Vec::new();
    for index in 0..rows.n_items() {
        let Some(label)=rows.string(index) else {continue;};
        let Some((w,h,rate))=timing_label(&label) else {continue;};
        available.push((index,w,h,rate));
    }
    let choice=if side=="secondary" {
        let &(index,w,h,rate)=available.iter().filter(|&(_,w,h,rate)|
            (*w,*h)!=(1024,768) && (640..=1600).contains(w) && (480..=1200).contains(h) && *rate>0)
            .min_by_key(|&&(_,w,h,rate)|(w.abs_diff(800)+h.abs_diff(600),rate.abs_diff(60000),rate))
            .unwrap_or_else(||panic!("no suitable advertised secondary timing: {available:?}"));
        let head_label=model(&head).and_then(|m|m.string(head.selected())).unwrap();
        let connector=head_label.rsplit_once(' ').unwrap().1.parse::<u32>().unwrap();
        let receipt=PathBuf::from(std::env::var_os("MELANIA_QEMU_SECONDARY_CHOICE_FILE").unwrap());
        // This is the intended GTK selection, written before the click,
        // not an expectation derived from what KMS later applies.
        std::fs::write(receipt,format!("{connector} {w} {h} {rate}\n")).unwrap();
        println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_EXPECTED connector={connector} size={w}x{h} refresh_millihz={rate}");
        index
    } else {
        available.iter().find(|&&(_,w,h,rate)|(w,h,rate)==(1024,768,60004))
            .expect("exact primary fixture timing").0
    };
    println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_SELECTED={side}");
    mode.set_selected(choice);
    spin("different resolution can be tried", || apply.is_mapped() && apply.is_sensitive());
    use melania_control::display_catalog::{self,CatalogCommand,CatalogReply};
    let late_kind=std::env::var("MELANIA_QEMU_LATE_PREVIEW");
    let repeat=late_kind.as_deref()==Ok("REPEAT_RESTORE_KEEP");
    let keep_then_revert=late_kind.as_deref()==Ok("REPEAT_KEEP_RESTORE");
    let rearm=repeat || late_kind.as_deref()==Ok("REARM_AFTER_REVERT");
    let old_revision=if rearm {
        let CatalogReply::Catalog{revision,heads:2}=display_catalog::request(&path,CatalogCommand::List).unwrap()
            else {panic!("missing original display catalog before Revert");};
        Some(revision)
    } else {None};
    if rearm || keep_then_revert || late_kind.as_deref()==Ok("YES_DISPOSABLE_QEMU") {
        spin("four normal scanouts finish before Settings issues its request", ||
            saw("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=4 generation=4"));
        println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_REQUEST_AFTER_FOUR_ACKS=true");
    }
    apply.emit_clicked();
    println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_TRY=true");

    const LAST_PREVIEW: &str = "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=10 crtcs=2";
    let first_decision_frame=if repeat || keep_then_revert {
        "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME=6 crtcs=2"
    } else {LAST_PREVIEW};
    spin("both confirmation actions plus two active windows", || {
        keep.is_mapped() && keep.is_sensitive() && revert.is_mapped() && saw(first_decision_frame)
    });
    if let Some(old)=old_revision {
        revert.emit_clicked();
        spin("same socket reopens the catalog only after a real restore and repaint", || {
            std::fs::read_to_string(&log).is_ok_and(|text|text.lines().any(|line|
                line.starts_with("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_CATALOG_REARMED ")))
        });
        let CatalogReply::Catalog{revision,heads:2}=display_catalog::request(&path,CatalogCommand::List).unwrap()
            else {panic!("missing fresh catalog after verified restore");};
        assert!(revision>old);
        assert_eq!(display_catalog::request(&path,CatalogCommand::Head{revision:old,index:0}).unwrap(),
            CatalogReply::Rejected);
        assert!(matches!(display_catalog::request(&path,CatalogCommand::Head{revision,index:0}).unwrap(),
            CatalogReply::Head{revision:seen,..} if seen==revision));
        assert_eq!(request(&path, ModeCommand::Status).unwrap(),ModeReply::Idle);
        println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_REARMED=true");
        if !repeat {
            window.close();
            return;
        }
        let refresh=button("Aggiorna monitor");
        spin("the reverted state closes the first dialog and resumes ordinary frame 7", ||
            !keep.is_mapped() && refresh.is_sensitive() &&
                saw("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=7 generation=7"));
        refresh.emit_clicked();
        spin("the fresh catalog shows the original current timing again",correct_head);
        let fresh=model(&mode).unwrap();
        let second=(0..fresh.n_items()).find(|index|fresh.string(*index).is_some_and(|label|
            timing_label(&label)==Some((1024,768,60004)))).expect("fresh exact timing after Revert");
        mode.set_selected(second);
        spin("the refreshed GTK mode is selectable again",||apply.is_mapped() && apply.is_sensitive());
        apply.emit_clicked();
        println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_SECOND_TRY_REVISION={revision}");
        spin("second confirmation follows true KMS frames",||
            keep.is_mapped() && keep.is_sensitive() && revert.is_mapped() && saw(LAST_PREVIEW));
    }
    let keep_generation=if repeat || keep_then_revert {
        let ModeReply::Preview{generation,..}=request(&path, ModeCommand::Status).unwrap()
            else {panic!("missing revision for the preview being kept");};
        Some(generation)
    } else {None};
    let kept_connector=model(&head).and_then(|m|m.string(head.selected()))
        .and_then(|label|label.rsplit_once(' ').and_then(|(_,id)|id.parse::<u32>().ok()));
    keep.emit_clicked();
    const ADOPTED: &str = "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_ADOPTED_CRTCS=2";
    spin("verified paired adoption closes the Settings confirmation", || {
        !keep.is_mapped() && saw(ADOPTED)
    });
    assert_eq!(request(&path, ModeCommand::Status).unwrap(), ModeReply::Idle);
    if let Some(old)=keep_generation {
        let mut latest=0;
        spin("the kept renderer reopens the same catalog socket at a fresh revision",|| {
            if let Ok(CatalogReply::Catalog{revision,heads:2})=
                display_catalog::request(&path,CatalogCommand::List) {
                latest=revision;
                revision>old
            } else {false}
        });
        assert_eq!(display_catalog::request(&path,CatalogCommand::Head{revision:old,index:0}).unwrap(),
            CatalogReply::Rejected);
        assert_eq!(request(&path, ModeCommand::Keep(old)).unwrap(),ModeReply::Rejected);
        assert_eq!(request(&path, ModeCommand::Revert(old)).unwrap(),ModeReply::Rejected);
        let mut found=false;
        for index in 0..2 {
            let CatalogReply::Head{connector,current,..}=display_catalog::request(
                &path,CatalogCommand::Head{revision:latest,index}).unwrap()
                else {panic!("refreshed kept catalog lost one of its original heads");};
            if Some(connector)==kept_connector {
                assert!(matches!(display_catalog::request(&path,
                    CatalogCommand::Mode{revision:latest,connector,index:current}).unwrap(),
                    CatalogReply::Mode{width:1024,height:768,refresh_millihz:60004,..}));
                found=true;
            }
        }
        assert!(found,"same previously selected connector is still available");
        println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_KEPT_CATALOG_REVISION={latest}");
        if keep_then_revert {
            let receipt=PathBuf::from(std::env::var_os("MELANIA_QEMU_SECONDARY_CHOICE_FILE").unwrap());
            std::fs::write(receipt.with_extension("kept"),format!("{latest}\n")).unwrap();
            let refresh=button("Aggiorna monitor");
            spin("frame 7 confirms continued rendering before a second selection",||
                refresh.is_sensitive() && saw("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=7 generation=7"));
            let previous_heads=head.model().expect("previous monitor model");
            refresh.emit_clicked();
            spin("refreshed kept display catalog replaces the old GTK model",||
                loaded() && head.model().is_some_and(|new|new!=previous_heads));
            let labels=model(&head).unwrap();
            let index=(0..labels.n_items()).find(|index|labels.string(*index).is_some_and(|label|
                label.rsplit_once(' ').and_then(|(_,id)|id.parse::<u32>().ok())
                    .is_some_and(|id|Some(id)!=kept_connector))).expect("original secondary connector after Keep");
            let previous_modes=mode.model().expect("previous connector's timing model");
            if head.selected()!=index {
                head.set_selected(index);
                assert!(!mode.is_sensitive() && !apply.is_sensitive(),
                    "a new monitor must immediately disable the old connector's rows");
                spin("secondary monitor timing replaces the old connector's GTK rows",||
                    head.selected()==index && loaded() &&
                    mode.model().is_some_and(|new|new!=previous_modes));
            }
            spin("refreshed secondary current timing is selected",||loaded() && model(&mode)
                .and_then(|m|m.string(mode.selected()))
                .is_some_and(|label|label.starts_with("1024 × 768 · ") && label.ends_with("(attuale)")));
            println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_SECOND_HEAD_ROWS_READY=true");
            let rows=model(&mode).unwrap();
            let (index,w,h,rate)=(0..rows.n_items()).filter_map(|index| {
                let row=rows.string(index)?;
                let (w,h,rate)=timing_label(&row)?;
                ((w,h)!=(1024,768) && (640..=1600).contains(&w) && (480..=1200).contains(&h))
                    .then_some((index,w,h,rate))
            }).min_by_key(|&(_,w,h,rate)|(w.abs_diff(800)+h.abs_diff(600),rate.abs_diff(60000)))
                .expect("secondary alternative exact timing");
            let label=labels.string(head.selected()).unwrap();
            let connector=label.rsplit_once(' ').unwrap().1.parse::<u32>().unwrap();
            mode.set_selected(index);
            spin("second selected GTK mode can be tried",||apply.is_sensitive());
            let receipt=PathBuf::from(std::env::var_os("MELANIA_QEMU_SECONDARY_CHOICE_FILE").unwrap());
            let temp=receipt.with_extension("tmp");
            std::fs::write(&temp,format!("{connector} {w} {h} {rate}\n")).unwrap();
            std::fs::rename(temp,receipt).unwrap();
            apply.emit_clicked();
            println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_KEPT_TRY_RIGHT={connector} {w} {h} {rate}");
            spin("second preview renders on the same session",||revert.is_mapped() && revert.is_sensitive() && saw(LAST_PREVIEW));
            let ModeReply::Preview{generation,..}=request(&path, ModeCommand::Status).unwrap()
                else {panic!("missing second preview revision");};
            assert_eq!(generation,latest);
            revert.emit_clicked();
            spin("second Revert repaints the previously kept baseline",||
                saw("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEPT_BASELINE_REPAINTED_CRTCS=2"));
            let CatalogReply::Catalog{revision,heads:2}=display_catalog::request(&path,CatalogCommand::List).unwrap()
                else {panic!("missing catalog on restored kept baseline");};
            assert!(revision>latest);
            assert_eq!(request(&path,ModeCommand::Keep(latest)).unwrap(),ModeReply::Rejected);
            println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_KEPT_SECOND_REVERT=true");
        }

    }
    println!("MELANIA_QEMU_GTK_NATIVE_DISPLAY_KEEP=true");
    window.close();
}

/// Exercise the real picker, optionally using a real confirmation button
/// once an independent DRM reader has verified the candidate.
#[test]
#[ignore = "requires Xvfb and the retained refresh QEMU catalogue"]
fn gtk_settings_requests_exact_same_size_refresh() {
    assert_eq!(
        std::env::var("MELANIA_QEMU_GTK_RETAINED_REFRESH").as_deref(),
        Ok("YES_DISPOSABLE_QEMU")
    );
    let path=PathBuf::from(std::env::var_os(MODE_SOCKET_ENV).unwrap());
    gtk::init().unwrap();
    // Start Xvfb and GTK before the compositor offers its bounded
    // request window. The fixture never creates another Wayland role.
    println!("MELANIA_QEMU_GTK_RETAINED_REFRESH_READY=true");
    spin_for("retained refresh private catalogue exists",Duration::from_secs(22),||path.exists());

    let window=gtk::Window::new();
    window.set_default_size(530,420);
    let page=GtkBox::new(Orientation::Vertical,8);
    window.set_child(Some(&page));
    super::display_catalog::append_native_modes(&page);
    let revert_gate=std::env::var_os("MELANIA_QEMU_GTK_RETAINED_REFRESH_REVERT_GATE").map(PathBuf::from);
    let keep_gate=std::env::var_os("MELANIA_QEMU_GTK_RETAINED_REFRESH_KEEP_GATE").map(PathBuf::from);
    let decision=match (revert_gate,keep_gate) {
        (None,None)=>None,
        (Some(gate),None)=>Some((gate,ModeCommand::Revert(1),"REVERT")),
        (None,Some(gate))=>Some((gate,ModeCommand::Keep(1),"KEEP")),
        (Some(_),Some(_))=>panic!("retained confirmation fixtures must be exclusive"),
    };
    let accepted=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if let Some((_,command,_))=&decision {
        super::display_preview::append_decision_mode_preview_fixture(&page,path.clone(),*command,accepted.clone());
    }
    window.present();
    let root=page.upcast::<Widget>();
    let dropdown=|tip| find::<DropDown>(&root,&|d|d.tooltip_text().as_deref()==Some(tip)).unwrap();
    let head=dropdown("Monitor");
    let mode=dropdown("Risoluzione e frequenza del monitor");
    let apply=find::<Button>(&root,&|b|b.label().as_deref()==Some("Prova per 50 secondi")).unwrap();

    let left=||mode.is_sensitive() && model(&mode).is_some_and(|m|
        m.n_items()==1 && m.string(0).as_deref()==Some("1280 × 800 · 74,994 Hz (attuale)"));
    spin("unchanged first monitor and its single mode",||
        model(&head).is_some_and(|m|m.n_items()==2) && left());
    assert!(!apply.is_sensitive(),"the unchanged monitor may not submit a request");
    head.set_selected(1);
    let choices=||model(&mode).and_then(|m|{
        if !mode.is_sensitive() || m.n_items()!=2 {return None;}
        let current=m.string(mode.selected())?;
        if current.as_str()!="1024 × 768 · 60,004 Hz (attuale)" {return None;}
        let alternate=(0..m.n_items()).find(|&index|
            m.string(index).as_deref().and_then(timing_label)==Some((1024,768,74993)))?;
        Some(alternate)
    });
    spin("two distinct refresh rates of the same size on the second monitor",||choices().is_some());
    let alternate=choices().unwrap();
    assert!(!apply.is_sensitive(),"the current mode may not submit a request");
    mode.set_selected(alternate);
    spin("the actual retained refresh row is eligible",||apply.is_sensitive());
    println!("MELANIA_QEMU_GTK_RETAINED_REFRESH_CLICK width=1024 height=768 from=60004 to=74993");
    apply.emit_clicked();
    spin("GTK read the compositor's queued response",||find::<gtk::Label>(&root,&|label|
        label.text().as_str()=="Richiesta inviata. Attendi la conferma sullo schermo.").is_some());
    assert!(!apply.is_sensitive(),"a queued request must not be submitted twice");
    println!("MELANIA_QEMU_GTK_RETAINED_REFRESH_QUEUED=true");
    if let Some((gate,command,tag))=decision {
        let revert=find::<Button>(&root,&|b|b.label().as_deref()==Some("Ripristina")).unwrap();
        let keep=find::<Button>(&root,&|b|b.label().as_deref()==Some("Mantieni")).unwrap();
        let keeping=command==ModeCommand::Keep(1);
        let button=if keeping {&keep} else {&revert};
        spin("the actual confirmation banner and independent candidate sample are ready",||
            button.is_mapped() && button.is_sensitive() &&
            std::fs::read(&gate).is_ok_and(|contents|contents==b"candidate-observed\n"));
        // is_visible() includes all ancestors. Check only after the parent
        // banner has opened in response to the compositor preview.
        assert_eq!(keep.is_visible(),keeping);
        let ModeReply::Preview{generation:1,remaining_ms}=request(&path,ModeCommand::Status).unwrap()
            else {panic!("missing live retained confirmation generation");};
        assert!((35000..=50000).contains(&remaining_ms));
        if !keeping {assert!(!keep.is_mapped() && !keep.is_sensitive());}
        println!("MELANIA_QEMU_GTK_RETAINED_{tag}_CLICK=true");
        button.emit_clicked();
        spin("the compositor accepted the actual widget request and closed the banner",||
            accepted.load(std::sync::atomic::Ordering::Acquire) && !button.is_mapped());
        println!("MELANIA_QEMU_GTK_RETAINED_{tag}_ACK=true");
        println!("MELANIA_QEMU_ACTIVE_SETTINGS_{tag}_QUEUED=generation:1 remaining_ms:{remaining_ms}");
    }
    window.close();
}
