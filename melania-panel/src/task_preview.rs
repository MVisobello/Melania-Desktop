//! Strict decoder for the private Melania compositor's fixed-size BMP
//! preview protocol. Its legacy BMP header declares positive height but
//! the GLES readback rows are already top-down (verified by real captures).
//! Do not decode arbitrary user-supplied BMP files with this specialized path.
use std::{fs,io::{self,Read},os::unix::fs::MetadataExt,path::Path};

const WIDTH:usize=256;
const HEIGHT:usize=160;
const SIZE:usize=54+WIDTH*HEIGHT*4;
pub struct PreviewPixels {pub width:i32,pub height:i32,pub rgba:Vec<u8>}

fn decode(bytes:&[u8])->Option<PreviewPixels>{
    if bytes.len()!=SIZE || &bytes[..2]!=b"BM"{return None;}
    let u32at=|n:usize|u32::from_le_bytes(bytes[n..n+4].try_into().unwrap());
    let u16at=|n:usize|u16::from_le_bytes(bytes[n..n+2].try_into().unwrap());
    if u32at(2)!=SIZE as u32 || u32at(10)!=54 || u32at(14)!=40 ||
        u32at(18)!=WIDTH as u32 || u32at(22)!=HEIGHT as u32 ||
        u16at(26)!=1 || u16at(28)!=32 || u32at(30)!=0 ||
        u32at(34)!=(WIDTH*HEIGHT*4) as u32 {return None;}
    let mut rgba=Vec::with_capacity(WIDTH*HEIGHT*4);
    for bgra in bytes[54..].chunks_exact(4){
        rgba.extend_from_slice(&[bgra[2],bgra[1],bgra[0],255]);
    }
    Some(PreviewPixels{width:WIDTH as i32,height:HEIGHT as i32,rgba})
}
pub fn read_private_preview(path:&Path)->io::Result<PreviewPixels>{
    let metadata=fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.mode()&0o077!=0 || metadata.len()!=SIZE as u64 {
        return Err(io::Error::new(io::ErrorKind::InvalidData,"Anteprima non privata o dimensione non valida"));
    }
    let mut data=Vec::with_capacity(SIZE);
    fs::File::open(path)?.take((SIZE+1) as u64).read_to_end(&mut data)?;
    decode(&data).ok_or_else(||io::Error::new(io::ErrorKind::InvalidData,"Anteprima BMP non valida"))
}

#[cfg(test)]
mod tests{
    use super::*;
    fn fixture()->Vec<u8>{
        let mut b=vec![0;SIZE];b[..2].copy_from_slice(b"BM");
        for (i,v) in [(2,SIZE as u32),(10,54),(14,40),(18,WIDTH as u32),(22,HEIGHT as u32),(34,(WIDTH*HEIGHT*4) as u32)]{
            b[i..i+4].copy_from_slice(&v.to_le_bytes());
        }
        b[26..28].copy_from_slice(&1u16.to_le_bytes());
        b[28..30].copy_from_slice(&32u16.to_le_bytes());
        b[54..58].copy_from_slice(&[20,40,60,0]);
        b[54+WIDTH*4..58+WIDTH*4].copy_from_slice(&[90,70,50,0]);
        b
    }
    #[test] fn producer_rows_are_upright_and_bgra_is_opaque_rgba(){
        let p=decode(&fixture()).unwrap();
        assert_eq!((p.width,p.height),(256,160));
        assert_eq!(&p.rgba[..4],&[60,40,20,255]);
        assert_eq!(&p.rgba[WIDTH*4..WIDTH*4+4],&[50,70,90,255]);
    }
    #[test] fn rejects_truncated_or_unexpected_images(){
        let mut bad=fixture();bad[28]=24;assert!(decode(&bad).is_none());
        assert!(decode(&fixture()[..54]).is_none());
    }
}
