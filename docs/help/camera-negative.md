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

## Set the inversion area

1. In **Edit**, press **C** or select **Edit > Inversion Area**.
2. Drag a box around the picture. Keep the film edges and the holder outside the box. When you release the button, Flexdrum uses the contents of the box to adjust the full frame.
3. To change the area, move the box or drag a handle. The adjustment changes when you release the button.
4. Select **Done** to hide the box. **Auto** continues to use the same area. Press **C** to show it again. Select **Clear** to use the full frame.

The box does not crop the picture or the export. The size of the box is in pixels. A 3F file that you save with Flexdrum keeps the area.

The RAW file stays unchanged. To keep your edits, select **File > Save As 3F**.
Flexdrum saves a separate file. The RAW file does not go into the Library.
