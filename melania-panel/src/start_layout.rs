//! Logical-pixel Start geometry. Keep the approved two-column launcher but
//! fit the output's usable size rather than relying on a fixed VM-sized box.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StartFit {
    pub width: i32,
    pub height: i32,
    pub compact: bool,
    pub narrow: bool,
}

pub fn fit(output_width: i32, output_height: i32, panel_height: i32) -> StartFit {
    // Layer-shell already reserves the panel. Reserve only the extra margin
    // for the requested size; don't add its height again to the anchor.
    let width=(output_width.saturating_mul(55)/100).clamp(520,640)
        .min(output_width.saturating_sub(16).max(1));
    let height=(output_height.saturating_mul(72)/100).clamp(540,660)
        .min(output_height.saturating_sub(panel_height.max(0)).saturating_sub(18).max(1));
    StartFit {width,height,compact:height<540,narrow:width<520}
}

/// The logo grows a little at the default bar size and scales within the
/// usable padded height on taller bars. Keep visual breathing room without
/// reintroducing a CSS rim; dimensions are already in logical pixels.
pub fn logo_size(panel_height:u16,top:bool)->i32 {
    (i32::from(panel_height)-if top {6}else{8}).clamp(44,72)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn start_logo_scales_without_forcing_a_larger_panel(){
        assert_eq!(logo_size(52,false),44);
        assert_eq!(logo_size(52,true),46);
        assert_eq!(logo_size(64,false),56);
        assert_eq!(logo_size(64,true),58);
        assert_eq!(logo_size(96,false),72);
        for height in 52..=96{
            assert!(logo_size(height,false)+8<=i32::from(height));
            assert!(logo_size(height,true)+6<=i32::from(height));
        }
    }

    #[test]
    fn fits_nested_virtualbox_and_typical_logical_outputs() {
        for (width,height,panel) in [(640,480,52),(800,600,52),(1024,585,52),
            (1366,768,52),(1920,1080,52),(800,500,72),(480,800,48)] {
            let menu=fit(width,height,panel);
            assert!(menu.width>0 && menu.height>0);
            assert!(menu.width+16<=width);
            assert!(menu.height+panel+18<=height);
        }
        assert_eq!(fit(1024,585,52),StartFit {width:563,height:515,compact:true,narrow:false});
        assert_eq!(fit(1920,1080,52),StartFit {width:640,height:660,compact:false,narrow:false});
        assert!(fit(480,800,52).narrow);
    }
    #[test]
    fn tall_or_scaled_bars_reduce_height_without_changing_columns() {
        assert_eq!(fit(1024,585,72).height,495);
        assert!(fit(640,480,52).compact);
        assert!(fit(1024,768,52).height>fit(1024,585,52).height);
    }
}
