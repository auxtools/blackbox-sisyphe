// The recorder's acceptance world. Each case makes one kind of change in its
// own tick and marks that tick, then crates/replay-format/tests/probe_world.rs
// reads the recording and checks the change is in the marked tick.
// run_probe.ps1 / run_probe.sh drive it.

/world
	maxx = 10
	maxy = 10
	maxz = 1
	turf = /turf/floor
	// not the defaults, so the header's copy of them says something
	map_format = SIDE_MAP
	icon_size = 48

/turf/floor
/turf/wall
	icon_state = "w"
/area/probe
	icon_state = "pa"
/area/probe/made
	icon_state = "pm"
/obj/thing
/obj/box
/mob/thing

var/list/facts = list()

/proc/ref_id(thing)
	var/ref = "\ref[thing]"
	return text2num(copytext(ref, 6, -1), 16)

/proc/app_id(atom/thing)
	return ref_id(thing.appearance)

/proc/next_case(name)
	replay_recorder_mark(name)
	sleep(world.tick_lag)

/particles/probe
	width = 64
	height = 64
	count = 10
	spawning = 2
	color = "#888888"
	icon = 'demo/thing.dmi'
	icon_state = "mark"
	velocity = list(0, 1)
	drift = generator("sphere", 0, 1)

/proc/particle_case(name, list/owners, particles/held)
	facts[name] = list("owners" = owners, "set" = held ? ref_id(held) : null)
	next_case(name)

// Each case sets particles, or one var of a set already out, in its own tick.
// The edit cases are the ones that need BYOND's change counter to move.
/proc/run_particle_cases(turf/T)
	// over the message's 1 KiB inline buffer, so BYOND moves it to the heap;
	// the cases after it show the same message still works
	var/obj/thing/bigger = new(T)
	var/particles/probe/big = new
	var/list/states = list()
	for(var/i in 1 to 60)
		states["a fairly long icon state name [i]"] = i
	big.icon_state = states
	bigger.particles = big
	facts["particles_big"] = list("owners" = list(list("obj", ref_id(bigger))), "set" = ref_id(big), "states" = states.len)
	next_case("particles_big")

	var/obj/thing/smoker = new(T)
	var/mob/thing/puffer = new(T)
	smoker.particles = new /particles/probe
	facts["particles_set"] = list("owners" = list(list("obj", ref_id(smoker))), "set" = ref_id(smoker.particles), "icon" = ref_id('demo/thing.dmi'))
	next_case("particles_set")

	smoker.particles.spawning = 5
	particle_case("particles_edit", list(list("obj", ref_id(smoker))), smoker.particles)

	puffer.particles = smoker.particles
	particle_case("particles_shared", list(list("mob", ref_id(puffer))), smoker.particles)

	smoker.particles.count = 20
	particle_case("particles_shared_edit", list(list("obj", ref_id(smoker)), list("mob", ref_id(puffer))), smoker.particles)

	puffer.particles = null
	particle_case("particles_null", list(list("mob", ref_id(puffer))), null)

	del(smoker.particles)
	particle_case("particles_del", list(list("obj", ref_id(smoker))), null)

/proc/order_case(name, turf/T)
	var/list/order = list()
	for(var/obj/thing/O in T)
		order += ref_id(O)
	facts[name] = list("cell" = ref_id(T), "order" = order)
	next_case(name)

// BYOND draws objs that tie on plane and layer in the tile's own order, oldest
// first. Each case leaves that order different from slot order.
/proc/run_order_cases()
	var/turf/tile = locate(1, 8, 1)
	var/turf/aside = locate(2, 8, 1)
	var/obj/thing/first = new(tile)
	var/obj/thing/second = new(tile)
	del(first)
	// the free list hands back first's slot, which is below second's
	var/obj/thing/third = new(tile)
	order_case("order_reuse", tile)

	second.loc = aside
	second.loc = tile
	order_case("order_return", tile)

	new /obj/thing(tile)
	third.loc = aside
	new /obj/thing(tile)
	order_case("order_middle", tile)

	// An obj alone on its tile, then a newcomer, then the old one leaves and
	// comes back to the end in the same tick. Its record reads exactly like the
	// one already written (it was last then too), so only a record written this
	// tick tells a reader the newcomer is now first.
	var/turf/lone = locate(3, 8, 1)
	var/obj/thing/loner = new(lone)
	order_case("order_alone", lone)

	new /obj/thing(lone)
	loner.loc = aside
	loner.loc = lone
	order_case("order_alone_returns", lone)

/proc/area_case(name, turf/T, area/A, before)
	facts[name] = list("cell" = ref_id(T), "area" = ref_id(A), "app" = app_id(A), "before" = before)
	next_case(name)

// None of these changes a turf's look, so only the hook every cell writer
// reports to can put the area changes in their tick, and only the read of
// every area the area looks.
/proc/run_area_cases()
	var/turf/joined = locate(3, 4, 1)
	var/area/outside = joined.loc
	var/area/probe/zone = locate(/area/probe)
	zone.contents += joined
	area_case("area_contents", joined, zone, app_id(outside))

	var/before = app_id(zone)
	var/mutable_appearance/weather = new
	weather.icon_state = "storm"
	weather.layer = 10
	zone.overlays += weather
	area_case("area_overlays", joined, zone, before)

	// Windows does this through a copy of the area setter, not a call to it
	var/turf/claimed = locate(3, 5, 1)
	var/area/probe/made/made = new(claimed)
	area_case("area_new", claimed, made, app_id(outside))

	// BYOND moves the area's turfs back to world.area itself, without the
	// area setter, then frees the id
	var/gone = ref_id(made)
	del(made)
	facts["area_del"] = list("cell" = ref_id(claimed), "area" = ref_id(claimed.loc), "gone" = gone)
	next_case("area_del")

/proc/bounds_case(name, obj/thing/box, mob/thing/person)
	box.alpha -= 1
	person.alpha -= 1
	facts[name] = list(
		"obj" = ref_id(box),
		"obj_bounds" = list(box.bound_x, box.bound_y, box.bound_width, box.bound_height),
		"mob" = ref_id(person),
		"mob_bounds" = list(person.bound_x, person.bound_y, person.bound_width, person.bound_height)
	)
	next_case(name)

/world/New()
	..()
	spawn(1)
		run_probe()
		text2file(json_encode(facts), "probe.json")
		world.log << "PROBE DONE"
		del(world)

/world/Del()
	replay_recorder_stop()
	var/list/status = replay_recorder_status()
	world.log << "PROBE atom ticks: [status["atom_hook_ticks"]] read the noted slots, [status["atom_sweep_ticks"]] read every slot"
	world.log << "PROBE atoms skipped: [status["atoms_skipped"]]"
	..()

/proc/run_probe()
	var/turf/T = locate(2, 2, 1)
	var/obj/thing/icon_obj = new(T)
	var/obj/thing/dir_obj = new(T)
	var/obj/thing/null_obj = new(T)
	var/obj/thing/boxed = new(T)
	var/obj/box/box = new(T)
	var/obj/thing/doomed = new(T)
	var/turf/painted = locate(4, 5, 1)
	var/turf/replaced_turf = locate(5, 2, 1)
	var/turf/overlaid_turf = locate(5, 3, 1)
	var/turf/colored_turf = locate(5, 4, 1)
	var/turf/turned_turf = locate(5, 6, 1)
	var/turf/assigned_turf = locate(5, 7, 1)
	// a look of its own, so deleting it shows
	var/turf/doomed_turf = locate(5, 8, 1)
	doomed_turf.icon_state = "d1"
	var/obj/thing/assigned = new(T)
	var/obj/thing/shifted = new(T)
	var/obj/thing/overlaid = new(T)
	var/obj/thing/filtered = new(T)
	var/obj/thing/defaults = new(T)
	var/mob/thing/mob = new(T)
	// every bound a different number, on an obj and on a mob
	var/obj/thing/sized = new(T)
	sized.bound_x = -5
	sized.bound_y = 3
	sized.bound_width = 96
	sized.bound_height = 64
	var/mob/thing/sized_mob = new(T)
	sized_mob.bound_x = -7
	sized_mob.bound_y = 9
	sized_mob.bound_width = 70
	sized_mob.bound_height = 50
	var/obj/thing/reused = new(T)
	reused.name = "reuse first"
	// in a container, where the Atom record is left out when only the counter moved
	var/obj/thing/stowed = new(box)
	stowed.name = "stow first"
	var/obj/thing/replaced = new(T)
	var/mob/thing/replaced_mob = new(T)
	var/obj/thing/named = new(T)
	named.name = "string [world.time] first"
	var/obj/thing/churned = new(T)
	var/obj/thing/flicked = new(T)
	var/obj/thing/flick_doomed = new(T)
	var/turf/flicked_turf = locate(6, 6, 1)
	var/obj/thing/holder = new(T)
	var/mob/thing/vis_mob = new(T)
	// members with no loc, which BYOND draws wherever a holder shows them
	var/obj/thing/member = new
	var/obj/thing/member2 = new
	var/turf/vis_turf = locate(7, 7, 1)
	var/turf/shown_turf = locate(8, 8, 1)
	// held from before the recording starts, so only the first tick's full
	// walk of the turf lists can put it in the file
	var/turf/kept_turf = locate(9, 9, 1)
	kept_turf.vis_contents += new /obj/thing
	// the same for an animation: only the first tick's read of every atom sees it
	var/obj/thing/pre_animated = new(T)
	animate(pre_animated, alpha = 10, time = 30, loop = -1)
	// an area with a cell before the start, for the first tick's full read
	new /area/probe(locate(9, 1, 1))

	// Looks and states built at run time, so BYOND frees them when they change.
	// The chat cases need them written before they change.
	var/obj/thing/old_look = new(T)
	old_look.name = "old look [world.time]"
	var/obj/thing/p_obj = new(T)
	p_obj.icon_state = "p-[world.time]"
	var/obj/thing/junk = new(T)
	var/obj/thing/r_obj = new(T)
	var/obj/thing/shown_twice = new(T)
	shown_twice.name = "twice [world.time]"
	var/obj/thing/stop_changed = new(T)
	stop_changed.name = "stop [world.time] first"

	// registered before the start, like most of a real game's assets, so the
	// recorder has to keep it while nothing records. A run-time icon, so
	// nothing but the chat that shows it can put it in the file.
	// (turned: the flick case's plain icon('demo/thing.dmi', "mark") is the
	// same resource, and it gets written long before the chat)
	var/icon/turned = icon('demo/thing.dmi', "mark")
	turned.Turn(90)
	var/asset = fcopy_rsc(turned)
	replay_recorder_asset("asset.probe.png", asset)

	// (the budget passed too, so a codebase landing in its slot fails the start; the key is
	// tests/common/mod.rs's KEY)
	var/error = replay_recorder_start("probe.replay", "probe world", 64, "replay-test-key", "")
	if(error)
		world.log << "PROBE START FAILED: [error]"
		return
	facts["map"] = list("maxx" = world.maxx, "maxy" = world.maxy, "map_format" = world.map_format, "icon_size" = world.icon_size)
	sleep(world.tick_lag)

	// The two reuse cases go first, while nothing else has freed an id, so the
	// first change's freed id is the one the second change gets back. Neither
	// reads `.appearance` first: that read caches the id on the atom and keeps
	// it alive. DM cannot see which id came back, so the test looks for the id
	// going free and being written again in the recording.
	reused.name = "reuse second"
	reused.name = "reuse third"
	facts["appearance_reuse"] = list("slot" = ref_id(reused))
	next_case("appearance_reuse")

	stowed.name = "stow second"
	stowed.name = "stow third"
	facts["appearance_reuse_boxed"] = list("slot" = ref_id(stowed))
	next_case("appearance_reuse_boxed")

	// Names built at run time, because a name written in the .dm is a
	// permanent string the world never frees.
	named.name = "string [world.time] second"
	named.name = "string [world.time] third"
	facts["string_reuse"] = list("slot" = ref_id(named), "name" = named.name)
	next_case("string_reuse")

	// A chat's picture names an appearance id BYOND freed and handed to
	// another obj since the last tick. The old look's definition is still in
	// the file until the chat flushes the release.
	old_look.name = "old look [world.time] second"
	var/obj/thing/reuser = new(T)
	reuser.name = "reuser [world.time]"
	replay_recorder_chat(list("alice"), "say", "", "<img src='\ref[reuser]'>")
	facts["chat_reused_appearance"] = list("old_slot" = ref_id(old_look), "name" = reuser.name)
	del(reuser)
	next_case("chat_reused_appearance")

	// p's old state string is freed, junk takes the freed appearance id and r's
	// new state takes the freed string id. The chat then writes r's appearance.
	p_obj.icon_state = "q-[world.time]"
	junk.dir = WEST
	r_obj.icon_state = "r-[world.time]"
	replay_recorder_chat(list("alice"), "say", "", "<img src='\ref[r_obj]'>")
	facts["chat_reused_string"] = list("slot" = ref_id(r_obj), "state" = r_obj.icon_state)
	next_case("chat_reused_string")

	// Two chats before one tick: the second one's releases must not land
	// ahead of the first one's picture.
	shown_twice.name = "twice [world.time] a"
	replay_recorder_chat(list("alice"), "say", "", "<img src='\ref[shown_twice]'>")
	shown_twice.name = "twice [world.time] b"
	replay_recorder_chat(list("alice"), "say", "second", "<b>second</b>")
	facts["two_chats"] = list("slot" = ref_id(shown_twice))
	next_case("two_chats")

	icon_obj.icon_state = "s2"
	facts["icon_state"] = list("slot" = ref_id(icon_obj))
	next_case("icon_state")

	dir_obj.dir = EAST
	facts["dir"] = list("slot" = ref_id(dir_obj))
	next_case("dir")

	facts["world_time"] = list("time" = world.time)
	next_case("world_time")

	null_obj.loc = null
	facts["loc_null"] = list("slot" = ref_id(null_obj))
	next_case("loc_null")

	boxed.loc = box
	facts["into_container"] = list("slot" = ref_id(boxed), "box" = ref_id(box))
	next_case("into_container")

	facts["del"] = list("slot" = ref_id(doomed))
	del(doomed)
	next_case("del")

	painted.icon_state = "t2"
	facts["turf_icon_state"] = list("cell" = ref_id(painted))
	next_case("turf_icon_state")

	// Every turf case changes one turf and nothing else, so the hook for that
	// path is the only thing that can put it in its tick. "before" is there so
	// a change BYOND treats as no change fails the case instead of passing it.
	var/before = app_id(replaced_turf)
	// in place, which BYOND does without its turf appearance setter
	replaced_turf = new /turf/wall(replaced_turf)
	facts["turf_replace"] = list("cell" = ref_id(replaced_turf), "app" = app_id(replaced_turf), "before" = before)
	next_case("turf_replace")

	before = app_id(overlaid_turf)
	var/mutable_appearance/turf_overlay = new
	turf_overlay.icon_state = "tov"
	overlaid_turf.overlays += turf_overlay
	facts["turf_overlays"] = list("cell" = ref_id(overlaid_turf), "app" = app_id(overlaid_turf), "before" = before)
	next_case("turf_overlays")

	before = app_id(colored_turf)
	colored_turf.color = "#ff0000"
	facts["turf_color"] = list("cell" = ref_id(colored_turf), "app" = app_id(colored_turf), "before" = before)
	next_case("turf_color")

	// a turf's dir has a setter of its own
	before = app_id(turned_turf)
	turned_turf.dir = EAST
	facts["turf_dir"] = list("cell" = ref_id(turned_turf), "app" = app_id(turned_turf), "before" = before)
	next_case("turf_dir")

	before = app_id(assigned_turf)
	var/mutable_appearance/turf_look = new
	turf_look.icon_state = "tma"
	assigned_turf.appearance = turf_look
	facts["turf_appearance_assign"] = list("cell" = ref_id(assigned_turf), "app" = app_id(assigned_turf), "before" = before)
	next_case("turf_appearance_assign")

	run_area_cases()

	// BYOND puts world.turf back in its place
	before = app_id(doomed_turf)
	var/doomed_cell = ref_id(doomed_turf)
	del(doomed_turf)
	facts["turf_del"] = list("cell" = doomed_cell, "app" = app_id(locate(5, 8, 1)), "before" = before)
	next_case("turf_del")

	var/mutable_appearance/MA = new
	MA.icon_state = "ma"
	MA.pixel_x = 7
	assigned.appearance = MA
	facts["appearance_assign"] = list("slot" = ref_id(assigned), "pixel_x" = assigned.pixel_x)
	next_case("appearance_assign")

	shifted.pixel_x = 5
	facts["pixel_x"] = list("slot" = ref_id(shifted))
	next_case("pixel_x")

	// One bound at a time on each of the two, so a field read from the wrong
	// offset shows. A bound alone does not move BYOND's change counter, so
	// bounds_case also changes the alpha, which does. The facts are what DM
	// reads back, not what it was told.
	bounds_case("bounds_initial", sized, sized_mob)
	sized.bound_x = -40
	sized_mob.bound_x = -20
	bounds_case("bound_x", sized, sized_mob)
	sized.bound_y = 12
	sized_mob.bound_y = 14
	bounds_case("bound_y", sized, sized_mob)
	sized.bound_width = 128
	sized_mob.bound_width = 80
	bounds_case("bound_width", sized, sized_mob)
	sized.bound_height = 96
	sized_mob.bound_height = 72
	bounds_case("bound_height", sized, sized_mob)

	var/mutable_appearance/OV = new
	OV.icon_state = "ov"
	overlaid.overlays += OV
	facts["overlays"] = list("slot" = ref_id(overlaid))
	next_case("overlays")

	// floor.dmi is named by nothing but this text, so only the text can put it in the file. The
	// font is named by nothing at all: the recorder has to write it on its own.
	var/obj/thing/texted = new(T)
	texted.maptext = "hi \icon['demo/floor.dmi']"
	texted.maptext_x = -7
	texted.maptext_y = 5
	texted.maptext_width = 96
	texted.maptext_height = 40
	facts["maptext"] = list("slot" = ref_id(texted), "text" = texted.maptext, "icon" = ref_id('demo/floor.dmi'), "font" = ref_id('Grand9K_Pixel.ttf'))
	next_case("maptext")

	// One of each type with its own numbers, so a value landing in the wrong
	// slot shows. The facts are the literals set here, not read back: DM reads
	// rays' factor back as its threshold.
	var/list/color_matrix = list()
	var/list/layer_matrix = list()
	for(var/i in 1 to 20)
		color_matrix += i * 0.25
		layer_matrix += i * 0.5
	var/thing_icon = ref_id('demo/thing.dmi')
	var/list/specs = list(
		list("args" = list(type = "blur", size = 1.5), "values" = list(1.5)),
		list("args" = list(type = "outline", size = 2, color = "#ff0000", flags = OUTLINE_SHARP), "values" = list(2), "color" = list(255, 0, 0, 255), "flags" = OUTLINE_SHARP),
		list("args" = list(type = "drop_shadow", x = 3, y = -4, size = 5, offset = 6, color = "#40506080"), "values" = list(5, 6, 3, -4), "color" = list(64, 80, 96, 128)),
		list("args" = list(type = "motion_blur", x = 7, y = 8), "values" = list(null, null, 7, 8)),
		list("args" = list(type = "wave", x = 9, y = 10, size = 11, offset = 0.5, flags = WAVE_SIDEWAYS), "values" = list(11, 0.5, 9, 10), "flags" = WAVE_SIDEWAYS),
		list("args" = list(type = "ripple", x = 12, y = 13, size = 14, repeat = 15, radius = 16, falloff = 17, flags = WAVE_BOUNDED), "values" = list(14, 16, 12, 13, 15, 17), "flags" = WAVE_BOUNDED),
		list("args" = list(type = "alpha", x = 18, y = 19, icon = 'demo/thing.dmi', flags = MASK_INVERSE), "values" = list(null, null, 18, 19), "icon" = thing_icon, "flags" = MASK_INVERSE),
		list("args" = list(type = "displace", x = 20, y = 21, size = 22, render_source = "probe_map"), "values" = list(22, null, 20, 21), "render_source" = "probe_map"),
		list("args" = list(type = "color", color = color_matrix, space = FILTER_COLOR_HSV), "matrix" = color_matrix, "flags" = FILTER_COLOR_HSV),
		list("args" = list(type = "radial_blur", x = 23, y = 24, size = 0.25), "values" = list(0.25, null, 23, 24)),
		list("args" = list(type = "angular_blur", x = 25, y = 26, size = 27), "values" = list(27, null, 25, 26)),
		list("args" = list(type = "rays", x = 28, y = 29, size = 30, offset = 31, density = 32, threshold = 0.75, factor = 0.125, color = "#ff0000"), "values" = list(30, 31, 28, 29, 32, 0.75, 0.125), "matrix" = list(1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0)),
		list("args" = list(type = "layer", x = 33, y = 34, render_source = "probe_layer", flags = FILTER_UNDERLAY, color = layer_matrix, transform = matrix(2, 0, 3, 0, 1, 4), blend_mode = BLEND_MULTIPLY), "values" = list(null, null, 33, 34), "render_source" = "probe_layer", "flags" = FILTER_UNDERLAY, "matrix" = layer_matrix, "transform" = list(2, 0, 3, 0, 1, 4), "blend_mode" = BLEND_MULTIPLY),
		list("args" = list(type = "bloom", threshold = "#102030", alpha = 200, size = 3, offset = 4), "values" = list(3, 4), "color" = list(16, 32, 48, 200)),
	)
	var/list/wanted = list()
	for(var/list/spec in specs)
		filtered.filters += filter(arglist(spec["args"]))
		spec -= "args"
		wanted[++wanted.len] = spec
	facts["filters"] = list("slot" = ref_id(filtered), "filters" = wanted)
	next_case("filters")

	// a filter given no color, to see whether BYOND stores a matrix for it
	defaults.filters += filter(type = "rays")
	defaults.filters += filter(type = "color")
	facts["filter_defaults"] = list("slot" = ref_id(defaults))
	next_case("filter_defaults")

	mob.icon_state = "m2"
	mob.pixel_x = 4
	facts["mob"] = list("slot" = ref_id(mob))
	next_case("mob")

	// built the same way as the one it replaces, so even the change counters
	// match, and only the free hook can tell
	var/old_ref = "\ref[replaced]"
	del(replaced)
	var/obj/thing/fresh = new(T)
	facts["slot_reuse"] = list("slot" = ref_id(fresh), "same_ref" = ("\ref[fresh]" == old_ref))
	next_case("slot_reuse")

	old_ref = "\ref[replaced_mob]"
	del(replaced_mob)
	var/mob/thing/fresh_mob = new(T)
	facts["mob_slot_reuse"] = list("slot" = ref_id(fresh_mob), "same_ref" = ("\ref[fresh_mob]" == old_ref))
	next_case("mob_slot_reuse")

	// Thousands of appearances and strings born and freed in one tick. Every
	// free hook has to fire on the game thread; the test fails on any other.
	for(var/i in 1 to 10000)
		churned.name = "churn [i]"
	facts["churn"] = list("slot" = ref_id(churned), "name" = churned.name)
	next_case("churn")

	// probe objs have no icon, so a state-only flick plays from no icon at all
	flick("f1", flicked)
	facts["flick_state"] = list("slot" = ref_id(flicked))
	next_case("flick_state")

	flick('demo/thing.dmi', flicked)
	facts["flick_icon"] = list("slot" = ref_id(flicked), "icon" = ref_id('demo/thing.dmi'))
	next_case("flick_icon")

	// an /icon datum goes through BYOND's resource-file path and comes out as an
	// icon made at run time
	flick(icon('demo/thing.dmi', "mark"), flicked)
	facts["flick_icon_datum"] = list("slot" = ref_id(flicked))
	next_case("flick_icon_datum")

	flick("t3", flicked_turf)
	facts["flick_turf"] = list("cell" = ref_id(flicked_turf))
	next_case("flick_turf")

	flick("m3", mob)
	facts["flick_mob"] = list("slot" = ref_id(mob))
	next_case("flick_mob")

	flick("gone", flick_doomed)
	facts["flick_then_del"] = list("slot" = ref_id(flick_doomed))
	del(flick_doomed)
	next_case("flick_then_del")

	holder.vis_contents += member
	holder.vis_contents += member2
	facts["vis_obj"] = list("slot" = ref_id(holder), "members" = list(ref_id(member), ref_id(member2)))
	next_case("vis_obj")

	vis_mob.vis_contents += member
	facts["vis_mob"] = list("slot" = ref_id(vis_mob), "members" = list(ref_id(member)))
	next_case("vis_mob")

	holder.vis_contents -= member
	facts["vis_remove"] = list("slot" = ref_id(holder), "members" = list(ref_id(member2)))
	next_case("vis_remove")

	vis_mob.vis_contents.Cut()
	facts["vis_cut"] = list("slot" = ref_id(vis_mob))
	next_case("vis_cut")

	// inside a container, and nothing in its Atom record changes with this
	boxed.vis_contents += member
	facts["vis_boxed"] = list("slot" = ref_id(boxed), "members" = list(ref_id(member)))
	next_case("vis_boxed")

	vis_turf.vis_contents += member2
	vis_turf.vis_contents += shown_turf
	facts["vis_turf"] = list("cell" = ref_id(vis_turf), "obj" = ref_id(member2), "turf" = ref_id(shown_turf))
	next_case("vis_turf")

	// held by both an obj and a turf, so both lists lose it in this tick
	facts["vis_member_del"] = list("slot" = ref_id(member2), "holder" = ref_id(holder), "cell" = ref_id(vis_turf))
	del(member2)
	next_case("vis_member_del")

	// Monkestation's turf.dm leans on what a turf replaced in place keeps
	kept_turf = new /turf/floor(kept_turf)
	facts["vis_turf_changed"] = list("cell" = ref_id(kept_turf), "length" = length(kept_turf.vis_contents))
	next_case("vis_turf_changed")

	// BYOND keeps a null as an entry of its own, id 0xFFFF, which draws nothing.
	// Monkestation's lit items carry these.
	var/obj/thing/empty_under = new(T)
	empty_under.underlays += null
	facts["empty_underlay"] = list("slot" = ref_id(empty_under), "length" = length(empty_under.underlays))
	next_case("empty_underlay")

	// past 65,535 bytes, so a u16 length would cut it
	var/long_html = "<i>0123456789</i>"
	while(length(long_html) < 70000)
		long_html += long_html
	replay_recorder_chat(list("alice", "bob"), "say", "plain", "<b>hi</b>")
	replay_recorder_chat(null, "ooc", "", long_html, TRUE)
	facts["chat"] = list("html_length" = length(long_html))
	next_case("chat")

	// the obj never lives to a tick, so only the chat can write what it showed
	var/obj/thing/pictured = new(T)
	pictured.name = "pictured [world.time]"
	// an icon and an overlay half off it, so a viewer drawing only the base icon looks wrong
	pictured.icon = 'demo/thing.dmi'
	pictured.icon_state = "mark"
	var/mutable_appearance/half = new
	half.icon = 'demo/floor.dmi'
	half.icon_state = "floor"
	half.pixel_x = 16
	pictured.overlays += half
	var/icon/flipped = icon('demo/floor.dmi')
	flipped.Flip(NORTH)
	var/flipped_rsc = fcopy_rsc(flipped)
	// (fl%6For is "floor" url-encoded, a state the icon has. Global, so the viewer's free camera
	// shows it too)
	replay_recorder_chat(list("alice"), "say", "", "<img class='icon' src='\ref[pictured]'> <img class=icon src='\ref[flipped_rsc]?state=fl%6For&dir=[EAST]&frame=2'> <img src='asset.probe.png'> <img src='asset.unknown.png'>", TRUE)
	facts["chat_images"] = list("slot" = ref_id(pictured), "app" = app_id(pictured), "name" = pictured.name, "icon" = ref_id(flipped_rsc), "asset" = ref_id(asset))
	del(pictured)
	next_case("chat_images")

	facts["anim_before_start"] = list("slot" = ref_id(pre_animated))
	next_case("anim_before_start")

	// The facts are what DM knows: world.time at the call and the delays it
	// passed. A sequence starts at the call's world.time plus its delay.
	var/obj/thing/anim_basic = new(T)
	animate(anim_basic, alpha = 50, time = 10, loop = 3, easing = SINE_EASING | EASE_OUT, delay = 2, tag = "ta")
	animate(pixel_x = 8, time = 5)
	facts["anim_basic"] = list("slot" = ref_id(anim_basic), "time" = world.time)
	next_case("anim_basic")

	var/obj/thing/anim_parallel = new(T)
	animate(anim_parallel, pixel_y = 4, time = 20, loop = -1, delay = 4)
	animate(anim_parallel, alpha = 100, time = 6, delay = 3, flags = ANIMATION_PARALLEL)
	facts["anim_parallel"] = list("slot" = ref_id(anim_parallel), "time" = world.time)
	next_case("anim_parallel")

	var/obj/thing/anim_continued = new(T)
	animate(anim_continued, alpha = 0, time = 5)
	animate(anim_continued, alpha = 255, time = 5, flags = ANIMATION_CONTINUE)
	facts["anim_continue"] = list("slot" = ref_id(anim_continued))
	next_case("anim_continue")

	// started a tick before, so the second call meets a chain already running
	var/obj/thing/anim_replaced = new(T)
	animate(anim_replaced, alpha = 0, time = 50)
	sleep(world.tick_lag)
	animate(anim_replaced, alpha = 255, time = 10, delay = 5)
	facts["anim_replace"] = list("slot" = ref_id(anim_replaced), "time" = world.time)
	next_case("anim_replace")

	animate(anim_replaced, alpha = 128, time = 4, flags = ANIMATION_END_NOW)
	facts["anim_end_now"] = list("slot" = ref_id(anim_replaced))
	next_case("anim_end_now")

	animate(anim_replaced)
	facts["anim_stop"] = list("slot" = ref_id(anim_replaced))
	next_case("anim_stop")

	var/obj/thing/anim_looped = new(T)
	animate(anim_looped, pixel_x = 4, time = 10, loop = -1)
	var/loop_start = world.time
	sleep(world.tick_lag)
	animate(anim_looped, pixel_x = 0, time = 5, flags = ANIMATION_END_LOOP)
	// the new sequence waits for the loop that is running to finish
	var/loops_done = -round(-(world.time - loop_start) / 10)
	facts["anim_end_loop"] = list("slot" = ref_id(anim_looped), "start" = loop_start + loops_done * 10)
	next_case("anim_end_loop")

	var/obj/thing/anim_sliced = new(T)
	animate(anim_sliced, alpha = 0, time = 10)
	animate(anim_sliced, time = 2, delay = 3, loop = 1, flags = ANIMATION_SLICE)
	facts["anim_slice"] = list("slot" = ref_id(anim_sliced), "time" = world.time)
	next_case("anim_slice")

	var/obj/thing/anim_relative = new(T)
	anim_relative.alpha = 100
	animate(anim_relative, alpha = 50, time = 4, flags = ANIMATION_RELATIVE)
	facts["anim_relative"] = list("slot" = ref_id(anim_relative), "alpha" = anim_relative.alpha)
	next_case("anim_relative")

	animate(mob, alpha = 20, time = 8)
	facts["anim_mob"] = list("slot" = ref_id(mob), "time" = world.time)
	next_case("anim_mob")

	// looping, so it is still there when the map grows
	var/turf/anim_turf = locate(3, 3, 1)
	animate(anim_turf, alpha = 100, time = 10, loop = -1)
	facts["anim_turf"] = list("cell" = ref_id(anim_turf), "time" = world.time)
	next_case("anim_turf")

	// BYOND's sweep clears a chain 3.5 ds after it ends, with no animate() call;
	// on Linux it does not go through the function the hook is on
	var/obj/thing/anim_swept = new(T)
	animate(anim_swept, alpha = 0, time = 2)
	facts["anim_swept_start"] = list("slot" = ref_id(anim_swept))
	next_case("anim_swept_start")
	sleep(6 * world.tick_lag)
	facts["anim_swept"] = list("slot" = ref_id(anim_swept))
	next_case("anim_swept")

	var/obj/thing/anim_doomed = new(T)
	animate(anim_doomed, alpha = 0, time = 50)
	sleep(world.tick_lag)
	facts["anim_then_del"] = list("slot" = ref_id(anim_doomed))
	del(anim_doomed)
	next_case("anim_then_del")

	run_particle_cases(T)
	run_order_cases()

	replay_recorder_client("login", "alice", null)
	replay_recorder_client("mob", "alice", mob)
	facts["client"] = list("slot" = ref_id(mob), "obj_error" = replay_recorder_client("mob", "alice", box))
	next_case("client")

	// a name given to a mob deleted in the same tick must not reach the file,
	// the mob that takes its slot keeps only its own, and a name taken back
	// leaves none
	var/mob/thing/doomed_mob = new(T)
	var/mob/thing/renamed = new(T)
	var/mob/thing/kept = new(T)
	sleep(world.tick_lag)
	var/doomed_slot = ref_id(doomed_mob)
	var/doomed_ref = "\ref[doomed_mob]"
	var/obj_error = replay_recorder_mob_name(box, "not a mob")
	replay_recorder_mob_name(doomed_mob, "doomed")
	del(doomed_mob)
	var/mob/thing/heir = new(T)
	replay_recorder_mob_name(heir, "heir")
	replay_recorder_mob_name(renamed, "temporary")
	replay_recorder_mob_name(renamed, "")
	replay_recorder_mob_name(kept, "kept")
	facts["mob_name"] = list("doomed_slot" = doomed_slot, "heir_slot" = ref_id(heir), "renamed_slot" = ref_id(renamed), "kept_slot" = ref_id(kept), "same_ref" = ("\ref[heir]" == doomed_ref), "obj_error" = obj_error)
	next_case("mob_name")

	world.maxz++
	world.maxx++
	painted = locate(4, 5, 1)
	// cell numbers move with maxx, both vis_turf's and that of the turf it shows
	vis_turf = locate(7, 7, 1)
	shown_turf = locate(8, 8, 1)
	anim_turf = locate(3, 3, 1)
	facts["map_grow"] = list("cell" = ref_id(painted), "maxx" = world.maxx, "maxy" = world.maxy, "maxz" = world.maxz, "vis_cell" = ref_id(vis_turf), "shown_cell" = ref_id(shown_turf), "vis_length" = length(vis_turf.vis_contents), "anim_cell" = ref_id(anim_turf))
	next_case("map_grow")

	sleep(world.tick_lag)
	facts["status_before_stop"] = replay_recorder_status()
	// no tick runs between these and the stop, so only stop can write them, and
	// the rename frees a look the stop's tick has to rewrite
	stop_changed.name = "stop [world.time] second"
	replay_recorder_mark("chat_at_stop")
	replay_recorder_chat(list("alice"), "say", "last words", "last words")
	facts["stop_error"] = replay_recorder_stop()
	facts["status"] = replay_recorder_status()
	facts["chat_at_stop"] = list("slot" = ref_id(stop_changed), "name" = stop_changed.name, "ticks" = facts["status"]["ticks"])
