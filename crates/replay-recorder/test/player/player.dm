// What one player sees: a client whose screen, images, eye, view and sight
// all differ from the defaults, then changed one stage at a time. The world
// never calls replay_recorder_client, so the View record's ckey is the only
// way a reader finds the player. crates/replay-format/tests/player_view.rs
// checks the recording against player.json; run_player.ps1 drives it, and
// tools/replay-viewer/check_demo.ps1 -Scene player takes pictures of it.
//
// The view is 9x7 around the eye obj at (7,9). The mob stands at (4,8), west of
// a wall at x 6, y 6 to 9. Behind the wall a mark at (8,7) is hidden from the
// mob but not from the eye, and the second mob at (9,7) shows through it by
// SEE_MOBS. The obj at (10,10) is invisibility 40, past see_invisible 30. Rows
// y 11 and 12 hold one filtered arrow of each type.

/world
	fps = 20
	view = 3
	icon_size = 32
	maxx = 15
	maxy = 15
	maxz = 1
	turf = /turf/floor
	mob = /mob/viewer

/turf/floor
	icon = 'floor.dmi'
	icon_state = "floor"

/turf/floor/wall
	icon_state = "alt"
	opacity = 1
	density = 1

/obj/thing
	icon = 'thing.dmi'
	icon_state = "arrow"

/obj/thing/mark
	icon_state = "mark"

/mob/viewer
	icon = 'thing.dmi'
	icon_state = "mob"

var/list/facts = list()
var/mob/viewer/second
var/obj/thing/eye_obj
var/obj/screen_master
var/obj/screen_relay
var/obj/thing/mark/screen_hud
var/image/on_turf
var/image/on_obj
var/obj/thing/vis_holder
var/image/vis_glow

/proc/ref_id(thing)
	var/ref = "\ref[thing]"
	return text2num(copytext(ref, 6, -1), 16)

// Marks the tick the change lands in, then tells the harness once the client
// has had time to draw it.
/proc/stage(name)
	replay_recorder_mark(name)
	spawn(10)
		world.log << "PLAYER [name]"

/world/New()
	..()
	build_scene()
	spawn(1)
		fdel("player.replay")
		fdel("player.json")
		// the key is tests/common/mod.rs's KEY
		var/error = replay_recorder_start("player.replay", "", "", "replay-test-key", "")
		world.log << (error ? "PLAYER START FAILED: [error]" : "PLAYER recording")

/world/Del()
	replay_recorder_stop()
	..()

/proc/build_scene()
	for(var/y in 6 to 9)
		new /turf/floor/wall(locate(6, y, 1))
	new /obj/thing/mark(locate(8, 7, 1))
	second = new /mob/viewer(locate(9, 7, 1))
	eye_obj = new /obj/thing(locate(7, 9, 1))
	eye_obj.dir = NORTH
	var/obj/thing/hidden = new(locate(10, 10, 1))
	hidden.invisibility = 40

	var/list/specs = list(
		list(type = "blur", size = 1),
		list(type = "outline", size = 1, color = "#ff0000", flags = OUTLINE_SHARP),
		list(type = "drop_shadow", x = 2, y = -2, size = 1, color = "#00000080"),
		list(type = "motion_blur", x = 3, y = 0),
		list(type = "wave", x = 4, y = 0, size = 1, flags = WAVE_SIDEWAYS),
		list(type = "ripple", size = 2, radius = 6, falloff = 1),
		list(type = "alpha", icon = 'thing.dmi', flags = MASK_INVERSE),
		list(type = "displace", icon = 'thing.dmi', size = 4),
		list(type = "color", color = list(0.3, 0.3, 0.3, 0, 0.6, 0.6, 0.6, 0, 0.1, 0.1, 0.1, 0, 0, 0, 0, 1, 0, 0, 0, 0)),
		list(type = "radial_blur", size = 0.05),
		list(type = "angular_blur", size = 4),
		list(type = "rays", size = 24, color = "#ffff00"),
		list(type = "layer", icon = 'thing.dmi', x = 8, y = 8),
		list(type = "bloom", threshold = "#606060", size = 2),
	)
	for(var/i in 1 to specs.len)
		var/obj/thing/filtered = new(locate(2 + (i - 1) % 7, i <= 7 ? 12 : 11, 1))
		filtered.filters += filter(arglist(specs[i]))

	// the game plane, drawn through a relay
	screen_master = new
	screen_master.appearance_flags = PLANE_MASTER
	screen_master.plane = 0
	screen_master.screen_loc = "CENTER"
	screen_master.render_target = "*game"
	screen_master.filters += filter(type = "drop_shadow", x = 2, y = -2, size = 2)
	screen_relay = new
	screen_relay.render_source = "*game"
	screen_relay.plane = 1
	// at "CENTER" it would draw the whole plane shifted by half a view
	screen_relay.screen_loc = "1,1"
	// a HUD button showing an obj that is nowhere
	screen_hud = new
	screen_hud.screen_loc = "WEST,SOUTH"
	screen_hud.plane = 10
	var/obj/thing/nowhere = new
	nowhere.plane = 10
	nowhere.pixel_x = 16
	screen_hud.vis_contents += nowhere

	on_turf = image('thing.dmi', locate(5, 10, 1), "mark")
	// looping, so the chain outlives the stages that unlist and relist it
	animate(on_turf, alpha = 100, time = 10, loop = -1)
	// the font is in the world only for the text to name: DreamSeeker loads a font file by its
	// reference, and the recorder has to write it without anything in the map using it
	var/font_file = 'Grand9K_Pixel.ttf'
	var/obj/thing/texted = new(locate(4, 7, 1))
	texted.maptext_width = 96
	texted.maptext_height = 32
	texted.icon_state = "mark"
	texted.maptext = "<span style='font-family: \"Grand9K Pixel\"; font-size: 6pt; -dm-text-outline: 1px black; color: white'>hello \icon[texted]</span>"
	var/obj/thing/target = new(locate(10, 8, 1))
	on_obj = image('thing.dmi', target, "flash")
	on_obj.pixel_y = 12

/mob/viewer/Login()
	..()
	if(src == second)
		return
	loc = locate(4, 8, 1)
	spawn(5)
		set_up_view(client)

/proc/set_up_view(client/C)
	var/mob/viewer/M = C.mob
	C.eye = eye_obj
	C.view = "9x7"
	C.pixel_x = 8
	M.sight |= SEE_MOBS
	M.see_invisible = 30
	C.screen += screen_master
	C.screen += screen_relay
	C.screen += screen_hud
	C.images += on_turf
	C.images += on_obj
	facts["ckey"] = C.ckey
	facts["setup"] = list(
		"mob" = ref_id(M),
		"eye" = ref_id(eye_obj),
		"screen" = list(ref_id(screen_master), ref_id(screen_relay), ref_id(screen_hud)),
		"images" = list(ref_id(on_turf), ref_id(on_obj)),
		"turf" = ref_id(on_turf.loc),
		"obj" = ref_id(on_obj.loc),
		"sight" = M.sight,
		"see_invisible" = M.see_invisible,
		"pixel_x" = C.pixel_x,
	)
	stage("setup")

// Each stage is a one-word verb: BYOND shows an underscore in a verb's name as
// a space, so a typed command could not name it.
/mob/viewer/verb/perspective()
	client.perspective = EYE_PERSPECTIVE
	// setting perspective alone sets no change bit, so the client goes on
	// drawing from the mob until something else about the view is sent
	client.pixel_y = 1
	client.pixel_y = 0
	facts["perspective"] = list("mob" = ref_id(src))
	stage("perspective")

/mob/viewer/verb/unrelay()
	client.screen -= screen_relay
	facts["unrelay"] = list("mob" = ref_id(src), "screen" = list(ref_id(screen_master)), "hud" = ref_id(screen_hud))
	del(screen_hud)
	stage("unrelay")

// on_turf stays alive in its global, so only no client listing it can make
// the recorder drop it. Setting icon_state twice frees the first new
// appearance at once, so the second can take the old one's id back.
/mob/viewer/verb/unimage()
	client.images -= on_turf
	on_obj.icon_state = "mob"
	on_obj.icon_state = "arrow"
	facts["unimage"] = list("mob" = ref_id(src), "images" = list(ref_id(on_obj)), "gone" = ref_id(on_turf))
	stage("unimage")

// on_turf's chain is the same one it had; the file forgot it with the image
/mob/viewer/verb/reimage()
	client.images += on_turf
	facts["reimage"] = list("mob" = ref_id(src), "image" = ref_id(on_turf))
	stage("reimage")

// on_obj is listed and has no chain yet. Animating alpha to the value it
// already has leaves the image looking the same, so its record is not written
// again and only the animate() hook can tell the recorder about the chain.
/mob/viewer/verb/animimage()
	animate(on_obj, alpha = on_obj.alpha, time = 10)
	facts["animimage"] = list("mob" = ref_id(src), "image" = ref_id(on_obj))
	stage("animimage")

// a turf in view and a listed image, each flicked to a state it does not show
/mob/viewer/verb/flicks()
	var/turf/T = locate(8, 10, 1)
	flick("alt", T)
	flick("mark", on_obj)
	facts["flicks"] = list("mob" = ref_id(src), "turf" = ref_id(T), "image" = ref_id(on_obj))
	stage("flicks")

var/list/more_images = list()

// DM's own order of the client's images, which a reader has to rebuild
/proc/image_ids(client/C)
	var/list/ids = list()
	for(var/image/I in C.images)
		ids += ref_id(I)
	return ids

// The list needs to be long enough that adding or dropping one image is
// shorter written as an edit than as the whole list.
/mob/viewer/verb/imagebulk()
	for(var/i in 1 to 8)
		var/image/I = image('thing.dmi', locate(1 + i, 3, 1), "mark")
		more_images += I
		client.images += I
	facts["imagebulk"] = list("mob" = ref_id(src), "images" = image_ids(client))
	stage("imagebulk")

/mob/viewer/verb/imageadd()
	var/image/I = image('thing.dmi', locate(10, 3, 1), "mark")
	more_images += I
	client.images += I
	facts["imageadd"] = list("mob" = ref_id(src), "images" = image_ids(client))
	stage("imageadd")

// Nothing is added in the same tick, so no new image takes the freed slot and
// the pool order stays DM's order.
/mob/viewer/verb/imagedrop()
	var/image/I = more_images[3]
	client.images -= I
	more_images -= I
	facts["imagedrop"] = list("mob" = ref_id(src), "images" = image_ids(client))
	stage("imagedrop")

// No client lists this image; only an obj's vis_contents does, the way a
// mechcomp teleporter shows its glow.
/mob/viewer/verb/visimage()
	vis_holder = new /obj/thing(locate(12, 3, 1))
	vis_glow = image(icon = 'thing.dmi', icon_state = "flash")
	vis_holder.vis_contents += vis_glow
	facts["visimage"] = list("mob" = ref_id(src), "holder" = ref_id(vis_holder), "image" = ref_id(vis_glow))
	stage("visimage")

// vis_glow stays alive in its global, so only the list losing it can make the
// recorder drop it.
/mob/viewer/verb/visdrop()
	vis_holder.vis_contents -= vis_glow
	facts["visdrop"] = list("mob" = ref_id(src), "holder" = ref_id(vis_holder), "image" = ref_id(vis_glow))
	stage("visdrop")

// Two HUD objects on one plane and layer, then the first removed and a third
// added in the same tick, so the third can land in the first's freed slot.
// DreamSeeker draws tied screen objects in the order it was sent the list,
// which is DM's order; the file has to give the same.
/mob/viewer/verb/screenorder()
	var/list/huds = list()
	for(var/i in 1 to 3)
		var/obj/thing/mark/O = new
		O.screen_loc = "EAST,NORTH"
		O.plane = 10
		huds += O
	client.screen += huds[1]
	client.screen += huds[2]
	sleep(world.tick_lag)
	client.screen -= huds[1]
	client.screen += huds[3]
	var/list/order = list()
	for(var/obj/O in client.screen)
		order += ref_id(O)
	facts["screenorder"] = list("mob" = ref_id(src), "screen" = order)
	stage("screenorder")

/mob/viewer/verb/swap()
	facts["swap"] = list("old" = ref_id(src), "new" = ref_id(second))
	client.mob = second
	stage("swap")

/mob/viewer/verb/finish()
	var/error = replay_recorder_stop()
	text2file(json_encode(facts), "player.json")
	world.log << "PLAYER stopped [error]"
