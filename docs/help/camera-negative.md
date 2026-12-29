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

Include clear, unexposed film at two opposite edges of the picture.
Flexdrum uses the camera black and white levels to measure the light.
If the clear edges agree, Flexdrum uses them to balance the colors and sets the levels from the picture between them.
Otherwise, the first fit ignores 5% at each edge to reduce the effect of the holder.
Colors can differ from a scanner.

The picture keeps all edges. The RAW file has no scan resolution for the film, so **Crop Scan** is not available.

The RAW file stays unchanged. To keep your edits, select **File > Save As 3F**.
Flexdrum saves a separate file. The RAW file does not go into the Library.
