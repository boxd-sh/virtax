use std::error::Error;
use std::fs::File;
use std::path::PathBuf;

use virtax_images::{ImageName, convert, empty, finish};

fn main() -> Result<(), Box<dyn Error>> {
    let usage = "usage: disk <image name|empty> <path> <size in bytes>";
    let [from, path, size] =
        <[String; 3]>::try_from(std::env::args().skip(1).collect::<Vec<_>>()).map_err(|_| usage)?;
    let path = PathBuf::from(path);
    let size: u64 = size.parse().map_err(|_| usage)?;
    let mut file = File::create_new(&path)?;
    match from.as_str() {
        "empty" => {
            empty(&mut file)?;
        }
        image => {
            let converted = convert(&ImageName::new(image), None, &mut file)?;
            println!("{:?}", converted.says);
        }
    }
    drop(file);
    finish(&path, size)?;
    Ok(())
}
