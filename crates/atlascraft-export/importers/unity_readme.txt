AtlasCraft export for Unity

1. Add the glTFast package (com.unity.cloud.gltfast) to the project with the Package Manager.
2. Copy this whole folder somewhere under the project's Assets folder.
3. Choose Tools > AtlasCraft > Import exported map and select the copied folder.
4. Check the Console for warnings about models with unexpected bounds.

Units are metres. Unity +X is east and +Z is north.
terrain/*.raw are 16-bit little-endian heightmaps, southmost row first.
terrain/*_splat.raw hold three bytes per texel: sand, grass, rock.
