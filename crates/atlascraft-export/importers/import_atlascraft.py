"""Imports an AtlasCraft export into the open Unreal level: terrain, roads, objects and water, the
player start and invisible walls along the bounds of the map.

Run it from the editor (Tools > Execute Python Script) with the Python Editor Script Plugin
enabled, or from another script:

    sys.path.append(folder_of_the_export)
    import import_atlascraft
    import_atlascraft.import_map(folder_of_the_export, "/Game/MyMap")

Running it again replaces what it made before. Imported assets are saved; the level is not. The
Landscape is made with LandscapeEditorSubsystem, which older engine versions do not have. Without
it, create the Landscape by hand as README.txt says: the script then moves and scales it.
"""

import array
import json
import math
import os
import sys

import unreal

DESTINATION = "/Game/AtlasCraft"
TAG = "AtlasCraft"
VERSION = 3
# Models used at least this often become one actor with instances instead of an actor each.
INSTANCED_FROM = 8
# Largest difference in centimetres between the heights of the export and of the Landscape.
HEIGHT_TOLERANCE = 5.0
# Room in centimetres between the ground and the middle of a player start.
START_CLEARANCE = 100.0
# Thickness of the walls along the bounds, and how far they reach over the highest ground.
WALL_THICKNESS = 200.0
WALL_HEADROOM = 20000.0


def vector(value):
    return unreal.Vector(value["x"], value["y"], value["z"])


# Models


def import_model(folder, asset, destination):
    task = unreal.AssetImportTask()
    task.set_editor_property("filename", os.path.join(folder, asset["file"]))
    task.set_editor_property("destination_path", destination + "/" + asset["id"].replace("-", "_"))
    task.set_editor_property("automated", True)
    task.set_editor_property("replace_existing", True)
    task.set_editor_property("save", False)
    unreal.AssetToolsHelpers.get_asset_tools().import_asset_tasks([task])
    loaded = [unreal.load_asset(path) for path in task.get_editor_property("imported_object_paths")]
    meshes = [item for item in loaded if isinstance(item, unreal.StaticMesh)]
    if not meshes:
        raise RuntimeError("No static mesh was imported from " + asset["file"])
    check_bounds(meshes, asset)
    for mesh in meshes:
        set_collision(mesh, asset["collision"])
    return meshes


def check_bounds(meshes, asset):
    """Warns if the glTF importer turned the axes differently from what the placements expect."""
    boxes = [mesh.get_bounding_box() for mesh in meshes]
    for axis in ("x", "y", "z"):
        low = min(getattr(box.min, axis) for box in boxes)
        high = max(getattr(box.max, axis) for box in boxes)
        if abs(low - asset["min"][axis]) > 5.0 or abs(high - asset["max"][axis]) > 5.0:
            unreal.log_warning(
                "AtlasCraft: {} was imported with other bounds than expected on {}; "
                "its objects may face the wrong way.".format(asset["file"], axis)
            )


def set_collision(mesh, collision):
    """Replaces whatever collision the importer made with that of the map."""
    body = mesh.get_editor_property("body_setup")
    shapes = unreal.KAggregateGeom()
    flag = unreal.CollisionTraceFlag.CTF_USE_SIMPLE_AS_COMPLEX
    if collision["type"] == "mesh":
        flag = unreal.CollisionTraceFlag.CTF_USE_COMPLEX_AS_SIMPLE
    elif collision["type"] == "box":
        low, high = vector(collision["min"]), vector(collision["max"])
        box = unreal.KBoxElem()
        box.set_editor_property("center", (low + high) * 0.5)
        box.set_editor_property("x", high.x - low.x)
        box.set_editor_property("y", high.y - low.y)
        box.set_editor_property("z", high.z - low.z)
        shapes.set_editor_property("box_elems", [box])
    body.set_editor_property("agg_geom", shapes)
    body.set_editor_property("collision_trace_flag", flag)


# Placement


def rotator(instance):
    rotation = unreal.Rotator(roll=0.0, pitch=0.0, yaw=instance["yaw"])
    if "up" in instance:
        # Tilted with the ground: the shortest turn from straight up, after the yaw.
        x, y, z = (instance["up"][axis] for axis in ("x", "y", "z"))
        angle = math.degrees(math.acos(max(-1.0, min(1.0, z))))
        axis = unreal.Vector(-y, x, 0.0)
        tilt = unreal.MathLibrary.rotator_from_axis_and_angle(axis, angle)
        rotation = unreal.MathLibrary.compose_rotators(rotation, tilt)
    return rotation


def mark(actor, label, asset):
    """The tags say that the actor is ours, and which model of the map it shows."""
    actor.set_actor_label(label)
    actor.set_folder_path(TAG)
    actor.set_editor_property("tags", [unreal.Name(TAG), unreal.Name(asset)])


def set_solid(component, solid):
    component.set_collision_profile_name("BlockAll" if solid else "NoCollision")


def place(actors, asset, meshes, instance):
    for mesh in meshes:
        # Spawning from the mesh itself fails when the editor runs as a commandlet.
        actor = actors.spawn_actor_from_class(
            unreal.StaticMeshActor, vector(instance["location"]), rotator(instance)
        )
        actor.static_mesh_component.set_static_mesh(mesh)
        actor.set_actor_scale3d(vector(instance["scale"]))
        mark(actor, instance["name"], asset["id"])
        set_solid(actor.static_mesh_component, asset["collision"]["type"] != "none")


def place_instanced(actors, asset, meshes, instances):
    transforms = [
        unreal.Transform(vector(i["location"]), rotator(i), vector(i["scale"])) for i in instances
    ]
    subobjects = unreal.get_engine_subsystem(unreal.SubobjectDataSubsystem)
    library = unreal.SubobjectDataBlueprintFunctionLibrary
    for mesh in meshes:
        actor = actors.spawn_actor_from_class(unreal.Actor, unreal.Vector(), unreal.Rotator())
        mark(actor, asset["id"] + "_instances", asset["id"])
        parent = subobjects.k2_gather_subobject_data_for_instance(actor)[0]
        handle, reason = subobjects.add_new_subobject(
            unreal.AddNewSubobjectParams(
                parent_handle=parent,
                new_class=unreal.HierarchicalInstancedStaticMeshComponent,
                blueprint_context=None,
            )
        )
        component = library.get_object(library.get_data(handle))
        if component is None:
            raise RuntimeError("Cannot add instances of {}: {}".format(asset["id"], reason))
        component.set_editor_property("static_mesh", mesh)
        set_solid(component, asset["collision"]["type"] != "none")
        component.add_instances(transforms, False, True)
        if component.get_instance_count() != len(transforms):
            raise RuntimeError("Not every instance of {} was added.".format(asset["id"]))


# Start and bounds


def place_start(actors, start):
    location = vector(start["position"])
    location.z += START_CLEARANCE
    actor = actors.spawn_actor_from_class(
        unreal.PlayerStart, location, unreal.Rotator(roll=0.0, pitch=0.0, yaw=start["yaw"])
    )
    mark(actor, "Start", "start")


def place_bounds(actors, bounds, landscape):
    """An invisible wall along every side of the bounds, from below the ground to high above it."""
    cube = unreal.load_asset("/Engine/BasicShapes/Cube")
    reach = landscape["scale"]["z"] * 256.0
    low = landscape["location"]["z"] - reach
    high = landscape["location"]["z"] + reach + WALL_HEADROOM
    corners = [(point["x"], point["y"]) for point in bounds["points"]]
    sides = list(zip(corners, corners[1:] + corners[:1]))
    # The walls stand outside the outline, whichever way round it was drawn.
    outside = 1.0 if sum(a[0] * b[1] - b[0] * a[1] for a, b in sides) > 0.0 else -1.0
    for number, (a, b) in enumerate(sides):
        along = (b[0] - a[0], b[1] - a[1])
        length = math.hypot(*along)
        out = (along[1] / length * outside, -along[0] / length * outside)
        actor = actors.spawn_actor_from_class(
            unreal.StaticMeshActor,
            unreal.Vector(
                (a[0] + b[0] + out[0] * WALL_THICKNESS) / 2.0,
                (a[1] + b[1] + out[1] * WALL_THICKNESS) / 2.0,
                (low + high) / 2.0,
            ),
            unreal.Rotator(roll=0.0, pitch=0.0, yaw=math.degrees(math.atan2(along[1], along[0]))),
        )
        # Long enough to close the corners; the cube has sides of 100 cm.
        actor.set_actor_scale3d(
            unreal.Vector(
                (length + 2.0 * WALL_THICKNESS) / 100.0,
                WALL_THICKNESS / 100.0,
                (high - low) / 100.0,
            )
        )
        component = actor.static_mesh_component
        component.set_static_mesh(cube)
        component.set_collision_profile_name("InvisibleWall")
        component.set_editor_property("cast_shadow", False)
        actor.set_actor_hidden_in_game(True)
        mark(actor, "Bounds_{}".format(number), "bounds")


# Terrain


def layer_material(landscape, destination):
    """A plain material that shows the painted layers in the colours of the editor."""
    path = destination + "/M_Landscape"
    editing = unreal.MaterialEditingLibrary
    if unreal.EditorAssetLibrary.does_asset_exist(path):
        # Made again, because the map may have other layers than last time.
        material = unreal.load_asset(path)
        editing.delete_all_material_expressions(material)
    else:
        material = unreal.AssetToolsHelpers.get_asset_tools().create_asset(
            "M_Landscape", destination, unreal.Material, unreal.MaterialFactoryNew()
        )
    blend = editing.create_material_expression(
        material, unreal.MaterialExpressionLandscapeLayerBlend, -400, 0
    )
    layers = []
    for layer in landscape["layers"]:
        entry = unreal.LayerBlendInput()
        entry.set_editor_property("layer_name", layer["name"])
        entry.set_editor_property("blend_type", unreal.LandscapeLayerBlendType.LB_WEIGHT_BLEND)
        entry.set_editor_property("const_layer_input", unreal.Vector(*layer["color"]))
        entry.set_editor_property("preview_weight", 1.0 if layer["name"] == "grass" else 0.0)
        layers.append(entry)
    blend.set_editor_property("layers", layers)
    editing.connect_material_property(blend, "", unreal.MaterialProperty.MP_BASE_COLOR)
    rough = editing.create_material_expression(
        material, unreal.MaterialExpressionConstant, -400, 300
    )
    rough.set_editor_property("r", 0.95)
    editing.connect_material_property(rough, "", unreal.MaterialProperty.MP_ROUGHNESS)
    editing.recompile_material(material)
    return material


def layer_info(editor, name, destination):
    path = "{}/{}_LayerInfo".format(destination, name)
    if unreal.EditorAssetLibrary.does_asset_exist(path):
        return unreal.load_asset(path)
    return editor.create_target_layer_info(name, destination)


def create_landscape(folder, landscape, destination, material):
    editor = unreal.get_editor_subsystem(unreal.LandscapeEditorSubsystem)
    for old in editor.get_landscapes():
        if old.actor_has_tag(TAG):
            editor.delete_landscape(old)
    location, scale = vector(landscape["location"]), vector(landscape["scale"])
    # The export has the first vertex, the engine asks for the centre.
    centre = unreal.Vector(
        location.x + (landscape["size_x"] - 1) * scale.x / 2.0,
        location.y + (landscape["size_y"] - 1) * scale.y / 2.0,
        location.z,
    )
    actor = editor.create_landscape(
        centre,
        unreal.Rotator(),
        scale,
        unreal.IntPoint(landscape["components_x"], landscape["components_y"]),
        landscape["sections_per_component"],
        landscape["quads_per_section"],
        material or layer_material(landscape, destination),
    )
    mark(actor, "Landscape", "landscape")
    layer = actor.get_edit_layers()[0].get_layer_name()
    editor.import_heightmap_from_file(
        actor, layer, os.path.join(folder, landscape["heightmap_png"])
    )
    if material is None:
        for item in landscape["layers"]:
            info = layer_info(editor, item["name"], destination)
            actor.set_target_layer_info(item["name"], info)
            editor.import_weightmap_from_file(
                actor, layer, item["name"], os.path.join(folder, item["weightmap"])
            )
    check_heights(editor, actor, folder, landscape)
    return actor


def check_heights(editor, actor, folder, landscape):
    """Fails unless the finished Landscape has the heights of the export."""
    stored = array.array("H")
    with open(os.path.join(folder, landscape["heightmap_r16"]), "rb") as stream:
        stored.frombytes(stream.read())
    if sys.byteorder == "big":
        stored.byteswap()
    # Asking for the merged result also makes the engine work it out before the level is saved.
    found = editor.get_heightmap_data(actor, "")
    if len(found) != len(stored):
        raise RuntimeError("The Landscape has another size than the heightmap.")
    base, step = landscape["location"]["z"], landscape["scale"]["z"] / 128.0
    worst = max(abs(h - (base + (s - 32768) * step)) for h, s in zip(found, stored))
    if worst > HEIGHT_TOLERANCE:
        raise RuntimeError("The Landscape is up to {:.1f} cm off the heightmap.".format(worst))
    unreal.log("AtlasCraft: Landscape made, at most {:.2f} cm off the heightmap.".format(worst))


def adjust_landscape(actors, landscape):
    """For engines that cannot make a Landscape from a script: uses the one made by hand."""
    found = [actor for actor in actors.get_all_level_actors() if isinstance(actor, unreal.Landscape)]
    if len(found) != 1:
        unreal.log_warning(
            "AtlasCraft: this engine version cannot create a Landscape from a script, and the "
            "level needs exactly one (found {}). Create it from {} with {} x {} components of "
            "{} x {} sections of {} quads, then run this script again.".format(
                len(found),
                landscape["heightmap_png"],
                landscape["components_x"],
                landscape["components_y"],
                landscape["sections_per_component"],
                landscape["sections_per_component"],
                landscape["quads_per_section"],
            )
        )
        return None
    found[0].set_actor_location(vector(landscape["location"]), False, False)
    found[0].set_actor_scale3d(vector(landscape["scale"]))
    return found[0]


def import_map(folder, destination=DESTINATION, landscape_material=None):
    """Imports the export in `folder` into the open level and returns its manifest.

    Assets go to the content folder `destination`. The Landscape gets `landscape_material`, or a
    plain one with the layers of the map.
    """
    with open(os.path.join(folder, "manifest.json"), encoding="utf-8") as stream:
        manifest = json.load(stream)
    if (manifest.get("format"), manifest.get("engine"), manifest.get("version")) != (
        "atlascraft-export",
        "unreal",
        VERSION,
    ):
        raise RuntimeError("Not an Unreal export of AtlasCraft this script can read.")

    # Every model is imported before the level is changed.
    assets = {asset["id"]: asset for asset in manifest["assets"]}
    models = {name: import_model(folder, asset, destination) for name, asset in assets.items()}
    actors = unreal.get_editor_subsystem(unreal.EditorActorSubsystem)
    for actor in actors.get_all_level_actors():
        if actor.actor_has_tag(TAG) and not isinstance(actor, unreal.LandscapeProxy):
            actors.destroy_actor(actor)
    uses = {}
    for instance in manifest["instances"]:
        uses.setdefault(instance["asset"], []).append(instance)
    for name, instances in uses.items():
        if len(instances) >= INSTANCED_FROM:
            place_instanced(actors, assets[name], models[name], instances)
        else:
            for instance in instances:
                place(actors, assets[name], models[name], instance)
    if "start" in manifest:
        place_start(actors, manifest["start"])
    if "bounds" in manifest:
        place_bounds(actors, manifest["bounds"], manifest["landscape"])
    if hasattr(unreal, "LandscapeEditorSubsystem"):
        create_landscape(folder, manifest["landscape"], destination, landscape_material)
    else:
        adjust_landscape(actors, manifest["landscape"])
    unreal.EditorAssetLibrary.save_directory(destination, only_if_is_dirty=False, recursive=True)
    unreal.log("AtlasCraft: placed {} models.".format(len(manifest["instances"])))
    return manifest


if __name__ == "__main__":
    import_map(os.path.dirname(os.path.abspath(__file__)))
