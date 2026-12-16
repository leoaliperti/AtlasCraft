AtlasCraft export for Unreal Engine

1. Enable the Python Editor Script Plugin.
2. Open the level. In Landscape mode choose New > Import from File and select terrain/height.png.
   Use the component count, sections per component and quads per section from "landscape" in
   manifest.json. The position and scale may be left as they are.
3. To paint the materials, give the Landscape a material with the layers sand, grass and rock and
   import terrain/weight_sand.png, weight_grass.png and weight_rock.png for them.
4. Choose Tools > Execute Python Script and run import_atlascraft.py from this folder. It places
   the objects, foundations and water, and moves and scales the Landscape to match them.
5. Check the Output Log for warnings.

Unreal units are centimetres. +X is east and +Y is south.
terrain/height.r16 holds the same heights as height.png, little-endian.
