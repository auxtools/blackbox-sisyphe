// A small world with real icons, for checking that a viewer draws a recording
// the way DreamSeeker draws the world. The probe world has no icons at all.
// run_demo.ps1 drives it. The 7x7 map fits one client view, so DreamSeeker's
// picture and the viewer's cover the same tiles.
//
// The icons (thing.dmi, floor.dmi) are 32x32:
//   arrow: four dirs, a colored square with a white square top-left and a black
//          bar on the edge it faces (S blue, N green, E orange, W purple)
//   mark:  red square with a yellow center
//   mob:   pink square with a black border
//   flash: two frames of 30 s each, white with a black cross, then black, so a
//          flick of it is still on its first frame in both pictures
//   floor, alt: two-tone checkers (green, blue)

/world
	fps = 20
	view = 3
	icon_size = 32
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

// weather the way SS13 draws it: an overlay on the area, over everything on
// its turfs
/area/weather

/obj/thing/mark
	icon_state = "mark"

/mob/viewer
	icon = 'thing.dmi'
	icon_state = "mob"

var/obj/thing/flicked

/mob/viewer/Login()
	..()
	loc = locate(4, 4, 1)
	// the client only plays a flick it was connected for
	spawn(10)
		flick("flash", flicked)
	// a .screenshot sent right after login saves nothing, so the harness waits
	// for this one before its first picture
	spawn(20)
		world.log << "DEMO settled"

/mob/viewer/verb/finish()
	world.log << "DEMO stopped [replay_recorder_stop()]"

/proc/ref_id(thing)
	var/ref = "\ref[thing]"
	return text2num(copytext(ref, 6, -1), 16)

/world/New()
	..()
	build_scene()
	spawn(1)
		record_scene()

/proc/build_scene()
	var/turf/alt_a = locate(1, 1, 1)
	var/turf/alt_b = locate(7, 7, 1)
	alt_a.icon_state = "alt"
	alt_b.icon_state = "alt"

	var/obj/thing/north = new(locate(4, 6, 1))
	north.dir = NORTH
	var/obj/thing/east = new(locate(3, 6, 1))
	east.dir = EAST
	var/obj/thing/west = new(locate(5, 6, 1))
	west.dir = WEST
	flicked = new /obj/thing(locate(2, 6, 1))

	var/obj/thing/shifted = new(locate(2, 2, 1))
	shifted.pixel_x = 5
	shifted.pixel_y = -3

	// the mark is made first and the arrow second, so tile order would draw the
	// arrow on top; the mark's higher layer has to win
	var/obj/thing/mark/high = new(locate(4, 2, 1))
	high.layer = OBJ_LAYER + 1
	high.pixel_x = 8
	new /obj/thing(locate(4, 2, 1))

	var/obj/thing/overlaid = new(locate(6, 2, 1))
	var/mutable_appearance/over = new
	over.icon = 'thing.dmi'
	over.icon_state = "mark"
	over.pixel_x = 8
	over.pixel_y = 8
	overlaid.overlays += over

	var/obj/thing/faded = new(locate(2, 4, 1))
	faded.alpha = 128

	var/obj/thing/tinted = new(locate(6, 4, 1))
	tinted.color = "#ff8080"

	new /obj/thing/mark(locate(6, 6, 1))

	// a mark that is nowhere, shown on an arrow through its vis_contents
	var/obj/thing/holder = new(locate(5, 4, 1))
	var/obj/thing/mark/shown = new
	shown.pixel_x = 10
	shown.pixel_y = 10
	holder.vis_contents += shown

	// a floor showing the turf with the lone mark on it. The shown turf itself
	// draws under the holder's own floor, at the same layer, so only what
	// stands on it shows, and the mark is what makes the case visible
	var/turf/window = locate(3, 3, 1)
	window.vis_contents += locate(6, 6, 1)

	var/area/weather/storm = new(locate(7, 2, 1))
	storm.contents += block(locate(7, 3, 1), locate(7, 5, 1))
	var/mutable_appearance/rain = new
	rain.icon = 'thing.dmi'
	rain.icon_state = "mark"
	rain.layer = FLY_LAYER
	rain.alpha = 128
	storm.overlays += rain

/proc/record_scene()
	fdel("demo.replay")
	fdel("demo.json")
	var/error = replay_recorder_start("demo.replay", icon_pack = "")
	if(error)
		world.log << "DEMO START FAILED: [error]"
		return
	// the first recorded tick holds the whole map; the only change after it is
	// the flick at login
	sleep(world.tick_lag)
	var/list/facts = list("floor" = ref_id('floor.dmi'), "thing" = ref_id('thing.dmi'))
	text2file(json_encode(facts), "demo.json")
	world.log << "DEMO recording"

/world/Del()
	replay_recorder_stop()
	..()
