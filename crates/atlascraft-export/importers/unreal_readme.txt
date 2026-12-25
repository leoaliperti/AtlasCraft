AtlasCraft export for Unreal Engine

1. Enable the Python Editor Script Plugin.
2. Open the level that is to receive the map.
3. Choose Tools > Execute Python Script and run import_atlascraft.py from this folder. It imports
   the models and places the terrain, roads, objects, foundations and water, a Player Start where
   the map has its start, and invisible walls along its bounds.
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
- To paint the materials, give the Landscape a material with the layers listed in
  manifest.json (sand, grass, rock and the painted surfaces) and import their weightmaps.

Unreal units are centimetres. +X is east and +Y is south.
terrain/height.r16 holds the same heights as height.png, little-endian.

manifest.json also has what a game may want to read itself, in centimetres:

- roads: the centre line of every road and path, its width between the outer edges of the lanes,
  its lanes, its length, and whether it is closed. A line goes straight on through junctions.
- surfaces: the grid in terrain/surfaces.r8, one byte per sample, north row first, west to east.
  The byte is an index into "names"; 0 means nothing is painted. Painted ground is also a layer of
  the Landscape, and painted roads have a material "surface-<name>".
- start, bounds and zones: the start with the yaw of an actor that looks along it, the corners of
  the bounds, and the named areas with their corners.
