//! Tells images that someone worked on from those straight out of a camera.

use crate::{CameraRawEdits, Crop};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use std::borrow::Cow;
use std::collections::HashMap;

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

pub fn is_editor(software: &str) -> bool {
    let software = software.trim().to_lowercase();
    EDITORS.iter().any(|editor| software.starts_with(editor))
}

/// The first XMP packet in an image file
pub fn embedded_xmp(data: &[u8]) -> Option<Cow<'_, str>> {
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

/// Goes through the settings at the top of the XMP, with their prefix, until
/// `visit` says true. A list of changes to parts of the image comes as its
/// name with an empty value.
fn any_setting(xmp: &str, mut visit: impl FnMut(&str, &str) -> bool) -> bool {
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
    let visit_attributes = |element: &BytesStart, visit: &mut dyn FnMut(&str, &str) -> bool| {
        element
            .attributes()
            .flatten()
            .any(|attribute| visit(attribute.key.as_ref(), attribute.value.as_ref()))
    };
    loop {
        match reader.read_event() {
            Ok(event @ (Event::Start(_) | Event::Empty(_))) => {
                let (Event::Start(element) | Event::Empty(element)) = &event else {
                    continue;
                };
                let name = element.name().as_ref().to_string();
                if name == "rdf:li"
                    && let Some(list) = open.iter().find(|name| is_local(name))
                    && visit(list, "")
                {
                    return true;
                }
                open.push(name);
                if is_description(&open) && visit_attributes(element, &mut visit) {
                    return true;
                }
                if matches!(event, Event::Empty(_)) {
                    open.pop();
                }
            }
            Ok(Event::Text(text)) => {
                if let Some((name, parents)) = open.split_last()
                    && is_description(parents)
                    && visit(name, text.as_ref())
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

/// Whether the XMP has Camera Raw settings that change the image. Lightroom
/// also writes them for images that nobody has touched.
pub fn has_changes(xmp: &str) -> bool {
    any_setting(xmp, |name, value| {
        is_local(name)
            || name
                .strip_prefix("crs:")
                .is_some_and(|name| is_change(name, value))
    })
}

/// The Camera Raw settings that can be applied to a preview. None if there
/// are none. `orientation` is the one from the camera.
pub fn applicable_edits(xmp: &str, orientation: u8) -> Option<CameraRawEdits> {
    let mut edits = Settings::read(xmp).edits();
    edits.orientation = edits.orientation.filter(|value| *value != orientation);
    (!edits.is_empty()).then_some(edits)
}

fn slider(value: f32) -> f32 {
    (value / 100.0).clamp(-1.0, 1.0)
}

/// The settings at the top of an XMP file, with their prefix
pub struct Settings(HashMap<String, String>);

impl Settings {
    pub fn read(xmp: &str) -> Self {
        let mut settings = HashMap::new();
        any_setting(xmp, |name, value| {
            settings.insert(name.to_string(), value.trim().to_string());
            false
        });
        Self(settings)
    }

    fn number(&self, name: &str) -> Option<f32> {
        let value: f32 = self.0.get(&format!("crs:{name}"))?.parse().ok()?;
        value.is_finite().then_some(value)
    }

    fn is_true(&self, name: &str) -> bool {
        self.0
            .get(&format!("crs:{name}"))
            .is_some_and(|value| value.eq_ignore_ascii_case("true"))
    }

    /// In kelvin. Files that aren't RAW have other names for relative values.
    pub fn temperature(&self) -> Option<f32> {
        self.number("Temperature")
            .or_else(|| self.number("ColorTemperature"))
            .filter(|kelvin| *kelvin >= 1000.0)
    }

    pub fn tint(&self) -> f32 {
        self.number("Tint").unwrap_or(0.0)
    }

    pub fn is_as_shot(&self) -> bool {
        self.0
            .get("crs:WhiteBalance")
            .is_none_or(|value| value == "As Shot")
    }

    pub fn edits(&self) -> CameraRawEdits {
        let number = |name: &str| self.number(name);
        let or_zero = |name: &str| self.number(name).unwrap_or(0.0);
        let mut edits = CameraRawEdits {
            exposure: or_zero("Exposure2012"),
            contrast: slider(or_zero("Contrast2012")),
            highlights: slider(or_zero("Highlights2012")),
            shadows: slider(or_zero("Shadows2012")),
            whites: slider(or_zero("Whites2012")),
            blacks: slider(or_zero("Blacks2012")),
            vibrance: slider(or_zero("Vibrance")),
            saturation: slider(or_zero("Saturation")),
            grayscale: self.is_true("ConvertToGrayscale"),
            ..Default::default()
        };
        // The sliders from before 2012, with their defaults
        let is_old = number("ProcessVersion").is_none_or(|version| version < 6.5);
        if is_old && !self.0.contains_key("crs:Exposure2012") {
            edits.exposure = or_zero("Exposure");
            edits.contrast = slider(number("Contrast").unwrap_or(25.0) - 25.0);
            edits.shadows = slider(or_zero("FillLight"));
            edits.blacks = slider(5.0 - number("Shadows").unwrap_or(5.0));
            edits.brightness = slider(number("Brightness").unwrap_or(50.0) - 50.0);
        }
        edits.exposure = edits.exposure.clamp(-5.0, 5.0);
        if self.is_true("HasCrop") {
            edits.crop = Some(Crop {
                left: or_zero("CropLeft"),
                top: or_zero("CropTop"),
                right: number("CropRight").unwrap_or(1.0),
                bottom: number("CropBottom").unwrap_or(1.0),
                angle: or_zero("CropAngle"),
            });
        }
        edits.orientation = self
            .0
            .get("tiff:Orientation")
            .and_then(|value| value.parse().ok())
            .filter(|value| (1..=8).contains(value));
        edits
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

    #[test]
    fn reads_settings_for_the_preview() {
        let edits = |attributes| applicable_edits(&xmp(attributes, ""), 1);
        let new = edits(
            r#"tiff:Orientation="6" crs:ProcessVersion="11.0" crs:Exposure2012="+0.50" crs:Shadows2012="-30" crs:Exposure="2" crs:HasCrop="True" crs:CropLeft="0.1" crs:CropBottom="0.9""#,
        )
        .unwrap();
        assert_eq!((new.exposure, new.shadows), (0.5, -0.3));
        assert_eq!(new.orientation, Some(6));
        let crop = new.crop.unwrap();
        assert_eq!((crop.left, crop.right, crop.bottom), (0.1, 1.0, 0.9));

        let old = r#"crs:ProcessVersion="5.7" crs:Exposure="-0.25" crs:Brightness="+75" crs:Contrast="+25" crs:Shadows="5""#;
        let expected = CameraRawEdits {
            exposure: -0.25,
            brightness: 0.25,
            ..Default::default()
        };
        assert_eq!(edits(old), Some(expected));

        assert_eq!(edits(r#"tiff:Orientation="1" crs:Shadows="5""#), None);
        assert_eq!(edits(r#"crs:Dehaze="+5""#), None);
        assert_eq!(edits(r#"crs:Saturation="NaN""#), None);
        assert_eq!(applicable_edits("", 1), None);
    }
}
