AtlasCraft export for Unity

1. Add the glTFast package (com.unity.cloud.gltfast) to the project with the Package Manager.
2. Copy this whole folder somewhere under the project's Assets folder.
3. Choose Tools > AtlasCraft > Import exported map and select the copied folder.
4. Check the Console for warnings about models with unexpected bounds.

Units are metres. Unity +X is east and +Z is north.
terrain/*.raw are 16-bit little-endian heightmaps, southmost row first.
terrain/*_splat.raw hold three bytes per texel: sand, grass, rock.

manifest.json also has what a game may want to read itself. The importer does not use it:

- roads: the centre line of every road and path, its width between the outer edges of the lanes,
  its lanes, its length, and whether it is closed. A line goes straight on through junctions.
- surfaces: the grid in terrain/surfaces.r8, one byte per sample, north row first, west to east.
  The byte is an index into "names"; 0 means nothing is painted. Painted roads have a material
  "surface-<name>"; the terrain does not show its paint.
- start, bounds and zones: the start with the yaw of an object that looks along it, the corners of
  the bounds, and the named areas with their corners.
