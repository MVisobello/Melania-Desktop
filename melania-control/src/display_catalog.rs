//! Bounded, revision-qualified display choices for native Settings.
//! One complete request/reply per private session socket connection.
pub const MAX_HEADS:u8=8;
pub const MAX_MODES:u8=128;
pub const MAX_CATALOG_REPLY:usize=80;

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Orientation {Normal,Degrees90,Degrees180,Degrees270}
impl Orientation {
    pub fn from_degrees(degrees:u16)->Option<Self> {
        match degrees {0=>Some(Self::Normal),90=>Some(Self::Degrees90),
            180=>Some(Self::Degrees180),270=>Some(Self::Degrees270),_=>None}
    }
    pub const ALL:[Self;4]=[Self::Normal,Self::Degrees90,Self::Degrees180,Self::Degrees270];
    pub fn bit(self)->u8 {1u8<<(self.degrees()/90)}
    pub fn degrees(self)->u16 {
        match self {Self::Normal=>0,Self::Degrees90=>90,Self::Degrees180=>180,Self::Degrees270=>270}
    }
}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct DisplayChoice {
    pub revision:u64,
    pub connector:u32,
    pub mode:u8,
    pub orientation:Orientation,
}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum CatalogCommand {
    List,
    Head{revision:u64,index:u8},
    Mode{revision:u64,connector:u32,index:u8},
    CurrentOrientation{revision:u64,connector:u32},
    Try(DisplayChoice),
}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum CatalogReply {
    Catalog{revision:u64,heads:u8},
    Head{revision:u64,connector:u32,current:u8,modes:u8,orientations:u8},
    Mode{revision:u64,connector:u32,index:u8,width:u16,height:u16,refresh_millihz:u32},
    CurrentOrientation{revision:u64,connector:u32,orientation:Orientation},
    Queued,
    Rejected,
}

fn number<T:std::str::FromStr>(field:&str)->Option<T> {
    (!field.is_empty() && field.bytes().all(|byte|byte.is_ascii_digit()) &&
        (field=="0" || !field.starts_with('0'))).then(||field.parse().ok()).flatten()
}
fn revision(field:&str)->Option<u64> {number(field).filter(|n|*n>0)}
fn connector(field:&str)->Option<u32> {number(field).filter(|n|*n>0)}
fn mode(field:&str)->Option<u8> {number(field).filter(|n|*n<MAX_MODES)}

fn fields(line:&str,limit:usize)->Option<Vec<&str>> {
    if line.len()>limit {return None;}
    Some(line.strip_suffix('\n')?.split(' ').collect())
}

impl CatalogCommand {
    pub fn parse(line:&str)->Option<Self> {
        match fields(line,crate::MAX_COMMAND)?.as_slice() {
            ["DISP","LIST"]=>Some(Self::List),
            ["DISP","HEAD",rev,index]=>Some(Self::Head{
                revision:revision(rev)?,index:number(index).filter(|n|*n<MAX_HEADS)?}),
            ["DISP","MODE",rev,head,index]=>Some(Self::Mode{
                revision:revision(rev)?,connector:connector(head)?,index:mode(index)?}),
            ["DISP","ORIENTATION",rev,head]=>Some(Self::CurrentOrientation{
                revision:revision(rev)?,connector:connector(head)?}),
            ["DISP","TRY",rev,head,index,rotation]=>Some(Self::Try(DisplayChoice{
                revision:revision(rev)?,connector:connector(head)?,mode:mode(index)?,
                orientation:Orientation::from_degrees(number(rotation)?)?})),
            _=>None,
        }
    }

    pub fn wire(self)->String {
        match self {
            Self::List=>"DISP LIST\n".into(),
            Self::Head{revision,index}=>format!("DISP HEAD {revision} {index}\n"),
            Self::Mode{revision,connector,index}=>format!("DISP MODE {revision} {connector} {index}\n"),
            Self::CurrentOrientation{revision,connector}=>format!("DISP ORIENTATION {revision} {connector}\n"),
            Self::Try(choice)=>format!("DISP TRY {} {} {} {}\n",
                choice.revision,choice.connector,choice.mode,choice.orientation.degrees()),
        }
    }
}

impl CatalogReply {
    pub fn parse(line:&str)->Option<Self> {
        match fields(line,MAX_CATALOG_REPLY)?.as_slice() {
            ["DISP","CATALOG",rev,heads]=>Some(Self::Catalog{revision:revision(rev)?,
                heads:number(heads).filter(|n|(1..=MAX_HEADS).contains(n))?}),
            ["DISP","HEAD",rev,head,current,count,rotation]=>{
                let modes=number(count).filter(|n|(1..=MAX_MODES).contains(n))?;
                Some(Self::Head{revision:revision(rev)?,connector:connector(head)?,
                    current:mode(current).filter(|n|*n<modes)?,modes,
                    orientations:number(rotation).filter(|n|(1..=15).contains(n) && (*n & 1)==1)?})
            },
            ["DISP","MODE",rev,head,index,w,h,refresh]=>Some(Self::Mode{
                revision:revision(rev)?,connector:connector(head)?,index:mode(index)?,
                width:number(w).filter(|n|(1..=16384).contains(n))?,
                height:number(h).filter(|n|(1..=16384).contains(n))?,
                refresh_millihz:number(refresh).filter(|n|*n>0)?}),
            ["DISP","ORIENTATION",rev,head,value]=>Some(Self::CurrentOrientation{
                revision:revision(rev)?,connector:connector(head)?,
                orientation:Orientation::from_degrees(number(value)?)?}),
            ["DISP","QUEUED"]=>Some(Self::Queued),
            ["DISP","REJECTED"]=>Some(Self::Rejected),
            _=>None,
        }
    }

    pub fn wire(self)->String {
        match self {
            Self::Catalog{revision,heads}=>format!("DISP CATALOG {revision} {heads}\n"),
            Self::Head{revision,connector,current,modes,orientations}=>
                format!("DISP HEAD {revision} {connector} {current} {modes} {orientations}\n"),
            Self::Mode{revision,connector,index,width,height,refresh_millihz}=>
                format!("DISP MODE {revision} {connector} {index} {width} {height} {refresh_millihz}\n"),
            Self::CurrentOrientation{revision,connector,orientation}=>
                format!("DISP ORIENTATION {revision} {connector} {}\n",orientation.degrees()),
            Self::Queued=>"DISP QUEUED\n".into(),
            Self::Rejected=>"DISP REJECTED\n".into(),
        }
    }
}

/// Reuse the private compositor endpoint and authenticate its path before
/// sending. A compositor that only implements confirmation replies won't
/// be mistaken for an implementation that accepts catalog TRY requests.
pub fn request(path:&std::path::Path,command:CatalogCommand)->std::io::Result<CatalogReply> {
    let line=crate::display_mode::request_text(path,&command.wire(),MAX_CATALOG_REPLY)?;
    CatalogReply::parse(&line).ok_or_else(||std::io::Error::other("invalid display catalog reply"))
}

/// Scale-only choices are separate from physical timing rows. The
/// diagnostic endpoint reports the actually acquired adjustable head.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct ScaleChoice {pub revision:u64,pub connector:u32,pub scale120:u32}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum ScaleCommand {Query,Options,PrimaryOptions,Try(ScaleChoice)}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum ScaleReply {
    Ready{revision:u64,connector:u32,current120:u32,offered120:u32},
    Options{revision:u64,connector:u32,current120:u32,mask:u16},
    Queued,Rejected,
}
/// Common fractional scales in ascending order. The mask is a capability,
/// not a promise that a later scene will still fit the selected output.
pub const SCALE_OPTIONS:[u32;10]=[120,150,180,210,240,270,300,360,420,480];
pub const SCALE_OPTION_MASK:u16=(1<<SCALE_OPTIONS.len())-1;
pub fn scale_options(mask:u16)->impl Iterator<Item=u32> {
    SCALE_OPTIONS.into_iter().enumerate().filter_map(move |(i,scale)|
        (mask & (1u16<<i)!=0).then_some(scale))
}
fn scale120(field:&str)->Option<u32> {number(field).filter(|n|(120..=480).contains(n))}
impl ScaleCommand {
    pub fn parse(line:&str)->Option<Self> {
        match fields(line,crate::MAX_COMMAND)?.as_slice(){
            ["SCALE","QUERY"]=>Some(Self::Query),
            ["SCALE","OPTIONS"]=>Some(Self::Options),
            ["SCALE","PRIMARY"]=>Some(Self::PrimaryOptions),
            ["SCALE","TRY",rev,id,scale]=>Some(Self::Try(ScaleChoice{
                revision:revision(rev)?,connector:connector(id)?,scale120:scale120(scale)?})),
            _=>None,
        }
    }
    pub fn wire(self)->String {match self {
        Self::Query=>"SCALE QUERY\n".into(),
        Self::Options=>"SCALE OPTIONS\n".into(),
        Self::PrimaryOptions=>"SCALE PRIMARY\n".into(),
        Self::Try(c)=>format!("SCALE TRY {} {} {}\n",c.revision,c.connector,c.scale120),
    }}
}
impl ScaleReply {
    pub fn parse(line:&str)->Option<Self> {match fields(line,MAX_CATALOG_REPLY)?.as_slice(){
        ["SCALE","READY",rev,id,current,offered]=>Some(Self::Ready{revision:revision(rev)?,
            connector:connector(id)?,current120:scale120(current)?,offered120:scale120(offered)?}),
        ["SCALE","OPTIONS",rev,id,current,mask]=>{
            let current120=scale120(current)?;
            let mask:u16=number(mask)?;
            if mask==0 || mask & !SCALE_OPTION_MASK!=0 || scale_options(mask).any(|s|s==current120) {return None;}
            Some(Self::Options{revision:revision(rev)?,connector:connector(id)?,current120,mask})
        },
        ["SCALE","QUEUED"]=>Some(Self::Queued),
        ["SCALE","REJECTED"]=>Some(Self::Rejected),
        _=>None,
    }}
    pub fn wire(self)->String {match self{
        Self::Ready{revision,connector,current120,offered120}=>
            format!("SCALE READY {revision} {connector} {current120} {offered120}\n"),
        Self::Options{revision,connector,current120,mask}=>
            format!("SCALE OPTIONS {revision} {connector} {current120} {mask}\n"),
        Self::Queued=>"SCALE QUEUED\n".into(),
        Self::Rejected=>"SCALE REJECTED\n".into(),
    }}
}
pub fn request_scale(path:&std::path::Path,command:ScaleCommand)->std::io::Result<ScaleReply>{
    let line=crate::display_mode::request_text(path,&command.wire(),MAX_CATALOG_REPLY)?;
    ScaleReply::parse(&line).ok_or_else(||std::io::Error::other("invalid display scale reply"))
}
#[cfg(test)]
#[test]
fn scale_catalog_framing_is_revision_and_connector_qualified(){
    let choice=ScaleChoice{revision:1,connector:43,scale120:150};
    assert_eq!(ScaleCommand::parse(&ScaleCommand::Try(choice).wire()),Some(ScaleCommand::Try(choice)));
    for invalid in ["SCALE TRY 0 43 150\n","SCALE TRY 1 0 150\n","SCALE TRY 1 43 0\n",
        "SCALE TRY 1 43 481\n","SCALE TRY 1 43 150\nMODE KEEP 1\n","SCALE TRY 1 43 150"] {
        assert_eq!(ScaleCommand::parse(invalid),None);
    }
    let reply=ScaleReply::Ready{revision:1,connector:43,current120:180,offered120:150};
    assert_eq!(ScaleReply::parse(&reply.wire()),Some(reply));
    assert_eq!(ScaleCommand::parse(&ScaleCommand::Options.wire()),Some(ScaleCommand::Options));
    assert_eq!(ScaleCommand::parse(&ScaleCommand::PrimaryOptions.wire()),Some(ScaleCommand::PrimaryOptions));
    let options=ScaleReply::Options{revision:1,connector:43,current120:180,mask:3};
    assert_eq!(ScaleReply::parse(&options.wire()),Some(options));
    assert_eq!(scale_options(3).collect::<Vec<_>>(),[120,150]);
    for invalid in ["SCALE OPTIONS 1 43 180 0\n","SCALE OPTIONS 1 43 180 4\n",
        "SCALE OPTIONS 1 43 180 1024\n","SCALE OPTIONS 0 43 180 3\n"] {
        assert_eq!(ScaleReply::parse(invalid),None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_framing_and_revision_bound_choice() {
        let request=CatalogCommand::Try(DisplayChoice{revision:u64::MAX,connector:u32::MAX,
            mode:127,orientation:Orientation::Degrees270});
        assert_eq!(CatalogCommand::parse(&request.wire()),Some(request));
        for line in ["DISP MODE 0 42 1\n","DISP TRY 3 0 2 0\n","DISP TRY 3 42 128 0\n",
            "DISP TRY 3 42 2 1\n","DISP TRY 3 42 02 0\n","DISP TRY 3 42 2 0",
            "DISP HEAD 3 8\n","DISP LIST\nMODE KEEP 1\n","DISP LIST\r\n"] {
            assert_eq!(CatalogCommand::parse(line),None);
        }
    }

    #[test]
    fn current_orientation_is_connector_and_revision_qualified() {
        let request=CatalogCommand::CurrentOrientation{revision:3,connector:42};
        assert_eq!(CatalogCommand::parse(&request.wire()),Some(request));
        for (index,orientation) in Orientation::ALL.into_iter().enumerate() {
            let reply=CatalogReply::CurrentOrientation{revision:3,connector:42,orientation};
            assert_eq!(CatalogReply::parse(&reply.wire()),Some(reply));
            assert_eq!(orientation.bit(),1<<index);
        }
        assert!(CatalogCommand::parse("DISP ORIENTATION 0 42\n").is_none());
        assert!(CatalogReply::parse("DISP ORIENTATION 3 0 90\n").is_none());
        assert!(CatalogReply::parse("DISP ORIENTATION 3 42 45\n").is_none());
    }

    #[test]
    fn same_size_modes_keep_their_actual_refresh_labels() {
        let row=|index,refresh_millihz|CatalogReply::Mode{revision:12,connector:42,index,
            width:1920,height:1080,refresh_millihz};
        for r in [row(3,59940),row(4,60000)] {assert_eq!(CatalogReply::parse(&r.wire()),Some(r));}
        let max=CatalogReply::Mode{revision:u64::MAX,connector:u32::MAX,index:127,
            width:16384,height:16384,refresh_millihz:u32::MAX};
        assert_eq!(CatalogReply::parse(&max.wire()),Some(max));
        assert!(CatalogReply::parse("DISP HEAD 3 42 1 1 1\n").is_none());
        assert!(CatalogReply::parse("DISP HEAD 3 42 0 1 2\n").is_none());
    }
}
