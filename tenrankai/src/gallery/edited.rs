//! Tells images that someone worked on from those straight out of a camera.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use std::borrow::Cow;

/// How the software field of an image starts when one of these saved it.
/// Cameras and phones write their firmware there.
const EDITORS: &[&str] = &[
    "acdsee",
    "adobe lightroom",
    "adobe photoshop",
    "affinity",
    "aperture",
    "capture nx",
    "capture one",
    "darktable",
    "digital photo professional",
    "dxo",
    "gimp",
    "imaging edge",
    "iphoto",
    "lightroom",
    "luminar",
    "nx studio",
    "on1",
    "paint.net",
    "paintshop",
    "photos 1",
    "picasa",
    "pixelmator",
    "pixinsight",
    "polarr",
    "rawtherapee",
    "siril",
    "snapseed",
    "viewnx",
    "vsco",
];

pub(super) fn is_editor(software: &str) -> bool {
    let software = software.trim().to_lowercase();
    EDITORS.iter().any(|editor| software.starts_with(editor))
}

/// The first XMP packet in an image file
pub(super) fn embedded_xmp(data: &[u8]) -> Option<Cow<'_, str>> {
    const END: &[u8] = b"</x:xmpmeta>";
    let start = memchr::memmem::find(data, b"<x:xmpmeta")?;
    let length = memchr::memmem::find(&data[start..], END)?;
    Some(String::from_utf8_lossy(
        &data[start..start + length + END.len()],
    ))
}

/// Whether a Camera Raw setting differs from what an untouched image has.
/// Sharpening and noise reduction are on by default, with values that depend
/// on the camera, so they don't count.
fn is_change(name: &str, value: &str) -> bool {
    let number = || value.trim().parse::<f64>().unwrap_or(0.0);
    match name {
        "HasCrop" | "ConvertToGrayscale" => value.eq_ignore_ascii_case("true"),
        "WhiteBalance" => value != "As Shot",
        "ToneCurveName" => !matches!(value, "Linear" | "Medium Contrast"),
        "ToneCurveName2012" => value != "Linear",
        // The defaults of old versions
        "Brightness" => ![0.0, 50.0].contains(&number()),
        "Contrast" => ![0.0, 25.0].contains(&number()),
        "Shadows" => ![0.0, 5.0].contains(&number()),
        "Exposure"
        | "Exposure2012"
        | "Contrast2012"
        | "Highlights2012"
        | "Shadows2012"
        | "Whites2012"
        | "Blacks2012"
        | "HighlightRecovery"
        | "FillLight"
        | "Clarity"
        | "Clarity2012"
        | "Texture"
        | "Dehaze"
        | "Vibrance"
        | "Saturation"
        | "ParametricShadows"
        | "ParametricDarks"
        | "ParametricLights"
        | "ParametricHighlights"
        | "SplitToningShadowSaturation"
        | "SplitToningHighlightSaturation"
        | "ColorGradeMidtoneSat"
        | "ColorGradeGlobalSat"
        | "ColorGradeShadowLum"
        | "ColorGradeMidtoneLum"
        | "ColorGradeHighlightLum"
        | "ColorGradeGlobalLum"
        | "CropAngle"
        | "PerspectiveUpright"
        | "PerspectiveVertical"
        | "PerspectiveHorizontal"
        | "PerspectiveRotate"
        | "PostCropVignetteAmount"
        | "GrainAmount" => number() != 0.0,
        _ => {
            [
                "HueAdjustment",
                "SaturationAdjustment",
                "LuminanceAdjustment",
            ]
            .iter()
            .any(|kind| name.starts_with(kind))
                && number() != 0.0
        }
    }
}

/// Lists of changes to parts of the image
fn is_local(name: &str) -> bool {
    matches!(
        name,
        "crs:MaskGroupBasedCorrections"
            | "crs:PaintBasedCorrections"
            | "crs:GradientBasedCorrections"
            | "crs:CircularGradientBasedCorrections"
            | "crs:RetouchInfo"
            | "crs:RetouchAreas"
    )
}

fn has_changed_attribute(element: &BytesStart) -> bool {
    element.attributes().flatten().any(|attribute| {
        attribute
            .key
            .as_ref()
            .strip_prefix("crs:")
            .is_some_and(|name| is_change(name, attribute.value.as_ref()))
    })
}

/// Whether the XMP has Camera Raw settings that change the image. Lightroom
/// also writes them for images that nobody has touched.
pub(super) fn has_changes(xmp: &str) -> bool {
    let mut reader = Reader::from_str(xmp);
    reader.config_mut().trim_text(true);
    // The elements around this one. Looks and masks have settings of their
    // own, further down.
    let mut open: Vec<String> = Vec::new();
    let is_description = |open: &[String]| {
        open.last().is_some_and(|name| name == "rdf:Description")
            && open
                .iter()
                .filter(|name| *name == "rdf:Description")
                .count()
                == 1
    };
    loop {
        match reader.read_event() {
            Ok(Event::Start(element)) => {
                let name = element.name().as_ref().to_string();
                if name == "rdf:li" && open.iter().any(|name| is_local(name)) {
                    return true;
                }
                open.push(name);
                if is_description(&open) && has_changed_attribute(&element) {
                    return true;
                }
            }
            Ok(Event::Empty(element)) => {
                let name = element.name().as_ref().to_string();
                if name == "rdf:li" && open.iter().any(|name| is_local(name)) {
                    return true;
                }
                if name == "rdf:Description"
                    && !open.contains(&name)
                    && has_changed_attribute(&element)
                {
                    return true;
                }
            }
            Ok(Event::Text(text)) => {
                if let Some((name, parents)) = open.split_last()
                    && is_description(parents)
                    && let Some(name) = name.strip_prefix("crs:")
                    && is_change(name, text.as_ref())
                {
                    return true;
                }
            }
            Ok(Event::End(_)) => {
                open.pop();
            }
            Ok(Event::Eof) | Err(_) => return false,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xmp(attributes: &str, inside: &str) -> String {
        format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF><rdf:Description rdf:about="" {attributes}>{inside}</rdf:Description></rdf:RDF></x:xmpmeta>"#
        )
    }

    #[test]
    fn default_settings_are_no_changes() {
        let defaults = r#"crs:WhiteBalance="As Shot" crs:Exposure2012="0.00" crs:Contrast2012="0" crs:Contrast="+25" crs:Brightness="+50" crs:Shadows="5" crs:Sharpness="40" crs:HasCrop="False" crs:ToneCurveName2012="Linear" crs:HasSettings="True""#;
        assert!(!has_changes(&xmp(defaults, "")));
        assert!(!has_changes(&xmp("dc:title=\"Pier\"", "")));
        assert!(!has_changes(""));
        let look = r#"<crs:Look><rdf:Description crs:Name="Adobe Color" crs:Contrast2012="+10"><crs:Exposure2012>1</crs:Exposure2012></rdf:Description></crs:Look><crs:RetouchAreas><rdf:Seq/></crs:RetouchAreas>"#;
        assert!(!has_changes(&xmp(defaults, look)));
    }

    #[test]
    fn finds_changes_in_all_forms() {
        for attributes in [
            r#"crs:Exposure2012="+0.50""#,
            r#"crs:Exposure2012="-0.50""#,
            r#"crs:Contrast="40""#,
            r#"crs:WhiteBalance="Custom""#,
            r#"crs:HasCrop="True""#,
            r#"crs:ConvertToGrayscale="True""#,
            r#"crs:SaturationAdjustmentBlue="-20""#,
        ] {
            assert!(has_changes(&xmp(attributes, "")), "{attributes}");
        }
        assert!(has_changes(&xmp(
            "",
            "<crs:Shadows2012>+30</crs:Shadows2012>"
        )));
        assert!(has_changes(&xmp(
            "",
            "<crs:MaskGroupBasedCorrections><rdf:Seq><rdf:li/></rdf:Seq></crs:MaskGroupBasedCorrections>"
        )));
        assert!(has_changes(
            r#"<x:xmpmeta><rdf:RDF><rdf:Description crs:Dehaze="+5"/></rdf:RDF></x:xmpmeta>"#
        ));
    }

    #[test]
    fn finds_the_xmp_in_a_file() {
        let packet = xmp(r#"crs:Vibrance="+12""#, "");
        let file = [b"\xff\xd8junk", packet.as_bytes(), b"\xff\xd9"].concat();
        assert_eq!(embedded_xmp(&file).unwrap(), packet);
        assert!(embedded_xmp(b"<x:xmpmeta cut off").is_none());
    }

    #[test]
    fn tells_programs_from_cameras() {
        for editor in [
            "Adobe Photoshop Lightroom Classic 14.4 (Macintosh)",
            "Adobe Photoshop CS3 Windows",
            "Picasa",
            "Photos 1.0.1",
            "GIMP 2.10.34",
        ] {
            assert!(is_editor(editor), "{editor}");
        }
        for camera in [
            "",
            "10.3.2",
            "ILCE-7CR v2.01",
            "Ver.1.10",
            "HDR+ 1.0.199571065z",
            "Adobe Camera 1.1",
            "RICOH GR IIIx HDF Ver. 1.60",
        ] {
            assert!(!is_editor(camera), "{camera}");
        }
    }
}
