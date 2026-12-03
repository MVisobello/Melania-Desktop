//! Melania's own accent presets. No GTK/system-wide configuration is changed.
use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Accent {
    #[default]
    Blue,
    Green,
    Violet,
    Red,
    Orange,
    Grey,
}

type Rgb=(u8,u8,u8);

impl Accent {
    pub const ALL:[Self;6]=[Self::Blue,Self::Green,Self::Violet,Self::Red,Self::Orange,Self::Grey];

    pub const fn id(self)->&'static str {
        match self {Self::Blue=>"blue",Self::Green=>"green",Self::Violet=>"violet",
            Self::Red=>"red",Self::Orange=>"orange",Self::Grey=>"grey"}
    }
    pub const fn label(self)->&'static str {
        match self {Self::Blue=>"Blu",Self::Green=>"Verde",Self::Violet=>"Viola",
            Self::Red=>"Rosso",Self::Orange=>"Arancione",Self::Grey=>"Grigio"}
    }
    pub fn from_id(id:&str)->Option<Self> {Self::ALL.into_iter().find(|shade|shade.id()==id)}
    pub fn css_class(self)->String {format!("melania-accent-{}",self.id())}

    /// Opaque text/indicator accent; glass uses separately tuned reflectance.
    pub const fn strong(self)->&'static str {
        match self {Self::Blue=>"#1762a8",Self::Green=>"#246349",Self::Violet=>"#65439e",
            Self::Red=>"#a33245",Self::Orange=>"#8e4a1f",Self::Grey=>"#465363"}
    }
    pub const fn soft(self)->&'static str {
        match self {Self::Blue=>"#7bc9ff",Self::Green=>"#82d6ad",Self::Violet=>"#cbb4ff",
            Self::Red=>"#ff9aab",Self::Orange=>"#ffc18d",Self::Grey=>"#c1cbd9"}
    }
    pub const fn panel_rgb(self)->[Rgb;3] {
        match self {
            Self::Blue=>[(84,151,215),(18,64,112),(6,31,67)],
            Self::Green=>[(83,159,123),(25,78,59),(10,42,32)],
            Self::Violet=>[(151,114,208),(70,43,117),(42,23,75)],
            Self::Red=>[(206,105,125),(115,38,57),(64,17,31)],
            Self::Orange=>[(205,136,83),(121,63,29),(66,36,19)],
            Self::Grey=>[(146,155,168),(63,73,86),(28,35,46)],
        }
    }
}

fn rgba(rgb:Rgb,alpha:f32)->String {format!("rgba({},{},{},{alpha:.2})",rgb.0,rgb.1,rgb.2)}

/// Scope CSS to the selected Melania window class. Blue retains its original
/// stylesheet. For the other presets, only RGB changes across glass bands;
/// the existing opacity strengths and the high-contrast override stay intact.
pub fn stylesheet()->String {
    let mut css=String::new();
    for accent in Accent::ALL.into_iter().filter(|a|*a!=Accent::Blue) {
        let class=accent.css_class();
        let base=format!("window.{class}:not(.high-contrast):not(.melania-high-contrast)");
        let strong=accent.strong();
        let soft=accent.soft();
        let [top,mid,bottom]=accent.panel_rgb();
        let _=writeln!(css,"{base} .settings-save {{ color: {strong}; border-color: {strong}; }}");
        let _=writeln!(css,"{base}.melania-theme-dark .settings-save {{ color: {soft}; border-color: {soft}; }}");
        let _=writeln!(css,"{base} .melania-tab-selected, {base} .melania-workspace-active {{ background: {strong}; color: #fff; }}");
        let _=writeln!(css,"{base} .melania-window-active, {base} .melania-window-group.melania-window-active > button {{ border-bottom-color: {soft}; }}");
        let _=writeln!(css,"{base}.melania-theme-light .melania-window-active, {base}.melania-theme-light .melania-window-group.melania-window-active > button {{ border-bottom-color: {strong}; }}");
        let _=writeln!(css,"{base} .files-top-tab.files-tab-active {{ box-shadow: inset 0 2px {strong}; }}");
        // Start keeps the same alpha and dark contrast as the blue launcher.
        // Use the darker flyout palette, not the bright panel highlight.
        let launch_top=(
            ((u16::from(mid.0)*3+u16::from(top.0))/4) as u8,
            ((u16::from(mid.1)*3+u16::from(top.1))/4) as u8,
            ((u16::from(mid.2)*3+u16::from(top.2))/4) as u8,
        );
        let aero=format!("{base}.melania-theme-aero");
        let _=writeln!(css,
            "{aero} .melania-start-panel.melania-launcher {{ background: linear-gradient(to bottom,{},{}); }}",
            rgba(launch_top,0.94),rgba(bottom,0.94));
        for (band,alpha) in [("glass-low",0.96),("glass-medium",0.91),
                             ("glass-high",0.84),("glass-max",0.76)] {
            let _=writeln!(css,"{aero}.{band} .melania-panel.melania-quick-modern, {aero}.{band} .melania-panel.melania-notifications-modern, {aero}.{band} .melania-calendar-panel {{ background: linear-gradient(to bottom,{},{} 30%,{}); }}",
                rgba(top,alpha),rgba(mid,alpha),rgba(bottom,alpha));
        }
        let pale=(top.0/3+170,top.1/3+170,top.2/3+170);
        let bands=[
            ("glass-low",[0.97,0.93,0.95,0.94]),
            ("glass-medium",[0.90,0.81,0.84,0.85]),
            ("glass-high",[0.79,0.62,0.67,0.70]),
            ("glass-max",[0.68,0.48,0.53,0.58]),
        ];
        for (band,[a,b,c,d]) in bands {
            let _=writeln!(css,"{aero}.{band} headerbar.melania-win7-header {{ background: linear-gradient(to bottom,{},{} 49%,{} 50%,{}); }}",
                rgba(pale,a),rgba(top,b),rgba(top,c),rgba(pale,d));
        }
    }
    css
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn arbitrary_user_input_is_not_interpolated() {
        let css=stylesheet();
        assert_eq!(Accent::from_id("red;}"),None);
        assert!(!css.contains("melania-accent-blue"));
        for a in Accent::ALL.into_iter().skip(1) {assert!(css.contains(&a.css_class()));}
        assert!(css.contains(":not(.high-contrast):not(.melania-high-contrast)"));
    }
    #[test] fn launcher_accent_preserves_readable_aero_opacity() {
        let css=stylesheet();
        for accent in Accent::ALL.into_iter().skip(1) {
            let rule=css.lines().find(|line|line.contains(&accent.css_class())
                && line.contains(".melania-start-panel.melania-launcher")).unwrap();
            assert!(rule.contains(".melania-theme-aero"));
            assert!(rule.contains(":not(.high-contrast):not(.melania-high-contrast)"));
            assert_eq!(rule.matches(",0.94)").count(),2);
            assert!(!rule.contains("color:"));
        }
    }
    #[test] fn alpha_stays_separate_from_color() {
        assert_eq!(rgba(Accent::Green.panel_rgb()[0],0.76),"rgba(83,159,123,0.76)");
        assert_eq!(rgba(Accent::Violet.panel_rgb()[0],0.76),"rgba(151,114,208,0.76)");
    }
}
