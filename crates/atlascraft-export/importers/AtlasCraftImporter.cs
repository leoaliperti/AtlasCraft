// Imports an AtlasCraft export into the open scene: terrain tiles, material layers, objects,
// foundations and water. Needs the glTFast package (com.unity.cloud.gltfast) for the GLB files.
//
// Copy the whole export folder somewhere under Assets, then use
// Tools > AtlasCraft > Import exported map and select that folder.
using System;
using System.Collections.Generic;
using System.IO;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEngine;

public static class AtlasCraftImporter
{
    const string RootName = "AtlasCraft map";

    [Serializable] class Manifest
    {
        public string format;
        public int version;
        public string engine;
        public float sea_level;
        public int height_resolution;
        public int splat_resolution;
        public Vector3 tile_size;
        public Tile[] tiles;
        public Layer[] layers;
        public Model[] assets;
        public Placement[] instances;
    }

    [Serializable] class Tile
    {
        public string name;
        public string height;
        public string splat;
        public Vector3 position;
    }

    [Serializable] class Layer
    {
        public string name;
        public int r;
        public int g;
        public int b;
    }

    [Serializable] class Model
    {
        public string id;
        public string file;
        public Vector3 min;
        public Vector3 max;
    }

    [Serializable] class Placement
    {
        public string name;
        public string asset;
        public Vector3 position;
        public float yaw;
        public Vector3 scale;
        public Vector3 up;
    }

    [MenuItem("Tools/AtlasCraft/Import exported map")]
    static void ChooseAndImport()
    {
        var folder = EditorUtility.OpenFolderPanel("AtlasCraft export folder", Application.dataPath, "");
        if (string.IsNullOrEmpty(folder)) return;
        try
        {
            Import(folder);
        }
        catch (Exception error)
        {
            Debug.LogException(error);
            EditorUtility.DisplayDialog("AtlasCraft", "Import failed: " + error.Message, "OK");
        }
    }

    public static void Import(string folder)
    {
        var full = Path.GetFullPath(folder).Replace('\\', '/').TrimEnd('/');
        var data = Path.GetFullPath(Application.dataPath).Replace('\\', '/').TrimEnd('/');
        if (!full.StartsWith(data + "/", StringComparison.Ordinal))
            throw new InvalidOperationException("Copy the export folder under Assets first.");
        var assetFolder = "Assets" + full.Substring(data.Length);
        AssetDatabase.Refresh();

        var manifest = JsonUtility.FromJson<Manifest>(File.ReadAllText(full + "/manifest.json"));
        if (manifest.format != "atlascraft-export" || manifest.engine != "unity" || manifest.version != 1)
            throw new InvalidOperationException("Not a Unity export of AtlasCraft this script can read.");

        // Every model is loaded before anything is changed.
        var models = new Dictionary<string, GameObject>();
        foreach (var model in manifest.assets)
        {
            var prefab = AssetDatabase.LoadAssetAtPath<GameObject>(assetFolder + "/" + model.file);
            if (prefab == null)
                throw new InvalidOperationException(
                    "Unity cannot read " + model.file + ". Install the glTFast package (com.unity.cloud.gltfast).");
            CheckBounds(prefab, model);
            models.Add(model.id, prefab);
        }

        var generated = assetFolder + "/Generated";
        if (!AssetDatabase.IsValidFolder(generated))
            AssetDatabase.CreateFolder(assetFolder, "Generated");
        var layers = CreateLayers(manifest, generated);

        var previous = GameObject.Find(RootName);
        if (previous != null) Undo.DestroyObjectImmediate(previous);
        var root = new GameObject(RootName);
        Undo.RegisterCreatedObjectUndo(root, "Import AtlasCraft map");

        foreach (var tile in manifest.tiles)
            CreateTile(manifest, tile, full, generated, layers, root.transform);

        foreach (var placement in manifest.instances)
        {
            var holder = new GameObject(placement.name);
            holder.transform.SetParent(root.transform, false);
            var rotation = Quaternion.Euler(0f, placement.yaw, 0f);
            // "up" is only given for models tilted with the ground.
            if (placement.up != Vector3.zero)
                rotation = Quaternion.FromToRotation(Vector3.up, placement.up) * rotation;
            holder.transform.SetPositionAndRotation(placement.position, rotation);
            holder.transform.localScale = placement.scale;
            var instance = (GameObject)PrefabUtility.InstantiatePrefab(models[placement.asset]);
            instance.transform.SetParent(holder.transform, false);
        }

        AssetDatabase.SaveAssets();
        EditorSceneManager.MarkSceneDirty(root.scene);
        Debug.Log("AtlasCraft: imported " + manifest.tiles.Length + " terrain tiles and "
            + manifest.instances.Length + " models.");
    }

    static TerrainLayer[] CreateLayers(Manifest manifest, string generated)
    {
        var layers = new TerrainLayer[manifest.layers.Length];
        for (var i = 0; i < layers.Length; i++)
        {
            var source = manifest.layers[i];
            var texture = new Texture2D(4, 4, TextureFormat.RGBA32, true);
            var pixels = new Color32[16];
            for (var p = 0; p < pixels.Length; p++)
                pixels[p] = new Color32((byte)source.r, (byte)source.g, (byte)source.b, 255);
            texture.SetPixels32(pixels);
            texture.Apply();
            AssetDatabase.CreateAsset(texture, generated + "/" + source.name + "_color.asset");
            var layer = new TerrainLayer { diffuseTexture = texture, tileSize = new Vector2(4f, 4f) };
            AssetDatabase.CreateAsset(layer, generated + "/" + source.name + ".terrainlayer");
            layers[i] = layer;
        }
        return layers;
    }

    static void CreateTile(Manifest manifest, Tile tile, string folder, string generated,
        TerrainLayer[] layers, Transform root)
    {
        var size = manifest.height_resolution;
        var raw = File.ReadAllBytes(folder + "/" + tile.height);
        if (raw.Length != size * size * 2)
            throw new InvalidDataException(tile.height + " has the wrong length.");
        var heights = new float[size, size];
        for (var z = 0; z < size; z++)
            for (var x = 0; x < size; x++)
            {
                var at = (z * size + x) * 2;
                heights[z, x] = (raw[at] | (raw[at + 1] << 8)) / 65535f;
            }

        var texels = manifest.splat_resolution;
        var splat = File.ReadAllBytes(folder + "/" + tile.splat);
        if (splat.Length != texels * texels * layers.Length)
            throw new InvalidDataException(tile.splat + " has the wrong length.");
        var weights = new float[texels, texels, layers.Length];
        for (var z = 0; z < texels; z++)
            for (var x = 0; x < texels; x++)
                for (var l = 0; l < layers.Length; l++)
                    weights[z, x, l] = splat[(z * texels + x) * layers.Length + l] / 255f;

        // The resolution is set first: setting it changes the size.
        var terrain = new TerrainData { heightmapResolution = size, alphamapResolution = texels };
        terrain.size = manifest.tile_size;
        terrain.SetHeights(0, 0, heights);
        AssetDatabase.CreateAsset(terrain, generated + "/" + tile.name + ".asset");
        terrain.terrainLayers = layers;
        terrain.SetAlphamaps(0, 0, weights);
        EditorUtility.SetDirty(terrain);

        var item = Terrain.CreateTerrainGameObject(terrain);
        item.name = tile.name;
        item.transform.SetParent(root, false);
        item.transform.position = tile.position;
        item.GetComponent<Terrain>().allowAutoConnect = true;
    }

    // Warns if the glTF importer turned the axes differently from what the placements expect.
    static void CheckBounds(GameObject prefab, Model model)
    {
        var found = false;
        var bounds = new Bounds();
        foreach (var filter in prefab.GetComponentsInChildren<MeshFilter>(true))
        {
            var mesh = filter.sharedMesh;
            if (mesh == null) continue;
            var toRoot = prefab.transform.worldToLocalMatrix * filter.transform.localToWorldMatrix;
            for (var corner = 0; corner < 8; corner++)
            {
                var sign = new Vector3((corner & 1) * 2 - 1, (corner & 2) - 1, (corner & 4) / 2 - 1);
                var point = toRoot.MultiplyPoint3x4(mesh.bounds.center + Vector3.Scale(mesh.bounds.extents, sign));
                if (found) bounds.Encapsulate(point);
                else bounds = new Bounds(point, Vector3.zero);
                found = true;
            }
        }
        if (!found || Vector3.Distance(bounds.min, model.min) > 0.05f || Vector3.Distance(bounds.max, model.max) > 0.05f)
            Debug.LogWarning("AtlasCraft: " + model.file + " was imported with other bounds than expected ("
                + bounds.min + " to " + bounds.max + " instead of " + model.min + " to " + model.max
                + "). Its objects may face the wrong way.");
    }
}
