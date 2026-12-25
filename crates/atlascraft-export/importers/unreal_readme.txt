AtlasCraft export for Unreal Engine

1. Enable the Python Editor Script Plugin.
2. Open the level that is to receive the map.
3. Choose Tools > Execute Python Script and run import_atlascraft.py from this folder. It imports
   the models and places the terrain, roads, objects, foundations and water.
4. Check the Output Log for warnings, and save the level.

Running the script again replaces what it made before: every actor with the tag AtlasCraft. The
assets go to /Game/AtlasCraft. Assets of models that are no longer in the map are not deleted.

From another script, also without opening the editor window:

    UnrealEditor-Cmd <project> -run=pythonscript -script=<script> -AllowCommandletRendering

    import sys
    sys.path.append("<this folder>")
    import import_atlascraft
    import_atlascraft.import_map("<this folder>", "/Game/MyMap", landscape_material=None)

A landscape_material of your own is used as it is: the weightmaps are then not imported.

Tried with Unreal Engine 5.9 on Linux. The Landscape is made with LandscapeEditorSubsystem, which
is experimental and which older versions do not have. With those, before step 3:

- In Landscape mode choose New > Import from File and select terrain/height.png. Use the component
  count, sections per component (along one side) and quads per section from "landscape" in
  manifest.json. The script sets the position and scale.
- To paint the materials, give the Landscape a material with the layers sand, grass and rock and
  import terrain/weight_sand.png, weight_grass.png and weight_rock.png for them.

Unreal units are centimetres. +X is east and +Y is south.
terrain/height.r16 holds the same heights as height.png, little-endian.
