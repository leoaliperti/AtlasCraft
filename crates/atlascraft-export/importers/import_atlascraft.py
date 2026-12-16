"""Imports an AtlasCraft export into the open Unreal level.

Run it from the editor (Tools > Execute Python Script) with the Python Editor Script Plugin
enabled. It imports the GLB models, places objects, foundations and water, and sets the position
and scale of the level's Landscape. This script does not create the Landscape from the heightmap:
do that by hand first, see README.txt.
"""

import json
import math
import os

import unreal

DESTINATION = "/Game/AtlasCraft"
TAG = "AtlasCraft"


def vector(value):
    return unreal.Vector(value["x"], value["y"], value["z"])


def import_model(folder, asset):
    task = unreal.AssetImportTask()
    task.set_editor_property("filename", os.path.join(folder, asset["file"]))
    task.set_editor_property("destination_path", DESTINATION + "/" + asset["id"].replace("-", "_"))
    task.set_editor_property("automated", True)
    task.set_editor_property("replace_existing", True)
    task.set_editor_property("save", True)
    unreal.AssetToolsHelpers.get_asset_tools().import_asset_tasks([task])
    loaded = [unreal.load_asset(path) for path in task.get_editor_property("imported_object_paths")]
    meshes = [item for item in loaded if isinstance(item, unreal.StaticMesh)]
    if not meshes:
        raise RuntimeError("No static mesh was imported from " + asset["file"])
    check_bounds(meshes, asset)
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


def place(actors, meshes, instance):
    rotation = unreal.Rotator(roll=0.0, pitch=0.0, yaw=instance["yaw"])
    if "up" in instance:
        # Tilted with the ground: the shortest turn from straight up, after the yaw.
        x, y, z = (instance["up"][axis] for axis in ("x", "y", "z"))
        angle = math.degrees(math.acos(max(-1.0, min(1.0, z))))
        axis = unreal.Vector(-y, x, 0.0)
        tilt = unreal.MathLibrary.rotator_from_axis_and_angle(axis, angle)
        rotation = unreal.MathLibrary.compose_rotators(rotation, tilt)
    for mesh in meshes:
        actor = actors.spawn_actor_from_object(mesh, vector(instance["location"]), rotation)
        actor.set_actor_scale3d(vector(instance["scale"]))
        actor.set_actor_label(instance["name"])
        actor.set_folder_path(TAG)
        actor.set_editor_property("tags", [unreal.Name(TAG)])


def place_landscape(actors, landscape):
    found = [actor for actor in actors.get_all_level_actors() if isinstance(actor, unreal.Landscape)]
    if len(found) != 1:
        unreal.log_warning(
            "AtlasCraft: the level needs exactly one Landscape (found {}). Create it from "
            "{} with {} x {} components of {} sections of {} quads, then run this script again.".format(
                len(found),
                landscape["heightmap_png"],
                landscape["components_x"],
                landscape["components_y"],
                landscape["sections_per_component"],
                landscape["quads_per_section"],
            )
        )
        return
    found[0].set_actor_location(vector(landscape["location"]), False, False)
    found[0].set_actor_scale3d(vector(landscape["scale"]))


def main():
    folder = os.path.dirname(os.path.abspath(__file__))
    with open(os.path.join(folder, "manifest.json"), encoding="utf-8") as stream:
        manifest = json.load(stream)
    if (manifest.get("format"), manifest.get("engine"), manifest.get("version")) != (
        "atlascraft-export",
        "unreal",
        1,
    ):
        raise RuntimeError("Not an Unreal export of AtlasCraft this script can read.")

    # Every model is imported before the level is changed.
    models = {asset["id"]: import_model(folder, asset) for asset in manifest["assets"]}
    actors = unreal.get_editor_subsystem(unreal.EditorActorSubsystem)
    for actor in actors.get_all_level_actors():
        if actor.actor_has_tag(TAG):
            actors.destroy_actor(actor)
    for instance in manifest["instances"]:
        place(actors, models[instance["asset"]], instance)
    place_landscape(actors, manifest["landscape"])
    unreal.log("AtlasCraft: placed {} models.".format(len(manifest["instances"])))


main()
