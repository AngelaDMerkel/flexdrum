---
title: Open a camera negative
description: Edit a RAW photo of a negative and export the picture.
section: film
order: 9
---
Use this command for a photo of a film negative with light behind the film.
Flexdrum can read Bayer RAW files from supported cameras in NEF, CR2, CR3 and ARW formats.

1. Select **File > Open Camera Negative**.
2. Select the RAW file. Flexdrum opens the picture in **Edit** as a color negative with the **FlexColor** conversion.
3. For black and white film, select **B&W negative** in [Develop](help:develop).
4. Select **File > Export** to make a picture. You do not need a 3F file.

Flexdrum uses the white level of the camera as an estimate of the light without film.
Colors can differ from a scanner. The first fit ignores 5% at each edge to reduce the effect of the holder.
The picture keeps those edges. The RAW file has no scan resolution for the film, so **Crop Scan** is not available.

The RAW file stays unchanged. To keep your edits, select **File > Save As 3F**.
Flexdrum saves a separate file. The RAW file does not go into the Library.
