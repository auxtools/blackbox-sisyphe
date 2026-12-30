// A small SIDE_MAP world, for checking that a viewer orders a recording the way
// DreamSeeker orders the world. check_demo.ps1 -Scene side drives it. The 7x7
// map fits one client view, so DreamSeeker's picture and the viewer's cover the
// same tiles.
//
// SIDE_MAP sorts by where a thing stands (its footprint: tile, step, pixel_x,
// pixel_y, bound_x, bound_y, sized bound_width by bound_height), not by layer
// and tile. pixel_z moves how it is drawn and not its footprint, so a thing
// with pixel_z overlaps its neighbor on screen while standing a tile away.
// Every group below is built so TOPDOWN_MAP would draw it the other way round.
//
// The icons (thing.dmi, floor.dmi) are 32x32, from the demo world:
//   arrow: four dirs, a colored square with a white square top-left and a black
//          bar on the edge it faces (S blue, N green, E orange, W purple)
//   mark:  red square with a yellow center
//   mob:   pink square with a black border

/world
	fps = 20
	view = 3
	icon_size = 32
	map_format = SIDE_MAP
	maxx = 7
	maxy = 7
	maxz = 1
	turf = /turf/floor
	mob = /mob/viewer

/turf/floor
	icon = 'floor.dmi'
	icon_state = "floor"

/obj/thing
	icon = 'thing.dmi'
	icon_state = "arrow"

/obj/thing/mark
	icon_state = "mark"

/mob/viewer
	icon = 'thing.dmi'
	icon_state = "mob"

/mob/npc
	icon = 'thing.dmi'
	icon_state = "mob"

/mob/viewer/Login()
	..()
	loc = locate(4, 4, 1)
	// a .screenshot sent right after login saves nothing, so the harness waits
	// for this one before its first picture
	spawn(20)
		world.log << "SIDE settled"

/mob/viewer/verb/finish()
	world.log << "SIDE stopped [replay_recorder_stop()]"

/world/New()
	..()
	build_scene()
	spawn(1)
		record_scene()

/proc/build_scene()
	// A wholly north of B: behind it, whatever its layer. B is drawn up into A
	// with pixel_z, which leaves its footprint where it stands
	var/obj/thing/north = new(locate(1, 6, 1))
	north.dir = EAST
	north.layer = OBJ_LAYER + 1
	var/obj/thing/mark/south = new(locate(1, 5, 1))
	south.pixel_z = 16

	// same row, same layer: the one whose box reaches further right is in front.
	// TOPDOWN_MAP breaks the tie the other way
	var/obj/thing/left = new(locate(3, 6, 1))
	left.dir = WEST
	var/obj/thing/mark/right = new(locate(4, 6, 1))
	right.pixel_x = -16

	// the arrow stands two tiles tall, so the mark a tile north of it is no
	// longer wholly north: the mark's higher layer puts it in front. Without the
	// bounds the mark is behind. The arrow is drawn up into the mark with pixel_z
	var/obj/thing/tall = new(locate(6, 4, 1))
	tall.dir = NORTH
	tall.bound_height = 64
	tall.pixel_z = 24
	var/obj/thing/mark/over_tall = new(locate(6, 5, 1))
	over_tall.layer = OBJ_LAYER + 1

	// bound_y = -32 moves the arrow's footprint a tile south, onto the mark's:
	// same footprint and layer, so the one the client lists later is in front.
	// Without it the arrow stands wholly north of the mark and is behind
	var/obj/thing/mark/beside_lowered = new(locate(7, 3, 1))
	beside_lowered.pixel_z = 16
	var/obj/thing/lowered = new(locate(7, 4, 1))
	lowered.dir = EAST
	lowered.bound_y = -32

	// a mob is sorted like an obj. It stands wholly north of the obj, so it is
	// behind it although a mob's layer is higher
	var/obj/thing/under_mob = new(locate(1, 2, 1))
	under_mob.dir = WEST
	var/mob/npc/npc = new(locate(1, 3, 1))
	npc.pixel_z = -16

	// layers of 10000 and up sort without position: by the order the client
	// lists them in, not by tile
	var/obj/thing/first = new(locate(3, 2, 1))
	first.layer = 10003
	first.dir = NORTH
	var/obj/thing/mark/second = new(locate(3, 3, 1))
	second.layer = 10003
	second.pixel_z = -16

/proc/ref_id(thing)
	var/ref = "\ref[thing]"
	return text2num(copytext(ref, 6, -1), 16)

/proc/record_scene()
	fdel("side.replay")
	fdel("side.json")
	var/error = replay_recorder_start("side.replay", icon_pack = "")
	if(error)
		world.log << "SIDE START FAILED: [error]"
		return
	// the first recorded tick holds the whole map
	sleep(world.tick_lag)
	var/list/facts = list("floor" = ref_id('floor.dmi'), "thing" = ref_id('thing.dmi'))
	text2file(json_encode(facts), "side.json")
	world.log << "SIDE recording"

/world/Del()
	replay_recorder_stop()
	..()
