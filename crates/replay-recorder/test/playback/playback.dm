// A world with players walking around, for testing the viewer's server
// (`replay-dump serve`): seeking, following a player, chat, and turning
// appearance_time into wall time. Nobody connects; the client events are faked
// through replay_recorder_client, which takes any mob. run_playback.ps1 drives
// it and runs replay-dump's tests on the recording. The icons are copies of
// test/demo's: DM takes no file from outside the .dme's folder.
//
// Every tick marks where each player's mob stands as "<ckey> x,y,z", or
// "<ckey> offline", in DM's own coordinates (from 1). That is the ground truth
// the follow test reads.
//
// Icons made at run time: seeker-mcp's ddmiworld cases (its base.dmi and
// over.dmi), each on an obj on z 2, and each also saved by the server with
// fcopy() into flat/, which is what the viewer has to rebuild pixel for pixel.
// playback.json names each case's obj and flat file.

/world
	fps = 20
	icon_size = 32
	maxx = 24
	maxy = 16
	maxz = 2
	turf = /turf/floor

/turf/floor
	icon = 'floor.dmi'
	icon_state = "floor"

/obj/thing
	icon = 'thing.dmi'
	icon_state = "arrow"

/obj/thing/mark
	icon_state = "mark"

/obj/locker
	icon = 'thing.dmi'
	icon_state = "mark"

/mob/walker
	icon = 'thing.dmi'
	icon_state = "mob"

var/list/facts = list("chat" = list("alice" = 0, "bob" = 0, "everyone" = 0), "ddmi" = list())
// ckey -> the mob it controls, while online
var/list/players = list()

/proc/ref_id(thing)
	var/ref = "\ref[thing]"
	return text2num(copytext(ref, 6, -1), 16)

/proc/turf_of(atom/thing)
	while(thing && !isturf(thing))
		thing = thing.loc
	return thing

/proc/control(ckey, mob/walker/mob)
	players[ckey] = mob
	replay_recorder_client("mob", ckey, mob)

/proc/chat(list/ckeys, type, text, html, is_global = FALSE)
	var/list/counts = facts["chat"]
	for(var/ckey in ckeys)
		counts[ckey]++
	if(is_global)
		counts["everyone"]++
	replay_recorder_chat(ckeys, type, text, html, is_global)

/obj/ddmi
	icon_state = ""

/proc/ddmi_obj(name, icon_or_file, flat)
	var/list/cases = facts["ddmi"]
	var/i = length(cases)
	var/obj/ddmi/thing = new(locate(1 + i % 24, 10 + round(i / 24), 2))
	thing.icon = icon_or_file
	cases[name] = list("slot" = ref_id(thing), "flat" = flat)
	return thing

/proc/ddmi_add(name, icon/I)
	fcopy(I, "flat/[name].dmi")
	return ddmi_obj(name, I, "flat/[name].dmi")

/proc/ddmi_make()
	var/icon/I
	ddmi_add("extract", icon('base.dmi', "dirs"))
	ddmi_add("extract_df", icon('base.dmi', "eight", EAST, 2))
	ddmi_add("extract_move", icon('base.dmi', "walk", moving = 1))
	ddmi_add("extract_still", icon('base.dmi', "walk", moving = 0))
	ddmi_add("whole", icon('base.dmi'))
	I = icon('base.dmi', "dirs"); I.Blend(rgb(255, 128, 0), ICON_MULTIPLY); var/obj/mul_col = ddmi_add("mul_col", I)
	I = icon('base.dmi', "dirs"); I.Blend(rgb(40, 20, 10), ICON_ADD); ddmi_add("add_col", I)
	I = icon('base.dmi', "dirs"); I.Blend(rgb(40, 20, 10), ICON_SUBTRACT); ddmi_add("sub_col", I)
	I = icon('base.dmi', "dirs"); I.Blend(rgb(0, 0, 255, 128), ICON_OVERLAY); ddmi_add("over_col", I)
	I = icon('base.dmi', "dirs"); I.Blend(rgb(0, 255, 0), ICON_UNDERLAY); ddmi_add("under_col", I)
	I = icon('base.dmi', "dirs"); I.Blend(rgb(200, 100, 50, 100), ICON_AND); ddmi_add("and_col", I)
	I = icon('base.dmi', "dirs"); I.Blend(rgb(200, 100, 50, 100), ICON_OR); ddmi_add("or_col", I)
	I = icon('base.dmi', "dirs"); I.Blend("#80ff40c0", ICON_MULTIPLY); ddmi_add("mul_rgba", I)
	I = icon('base.dmi'); I.Blend(icon('over.dmi'), ICON_OVERLAY); ddmi_add("over_icon", I)
	I = icon('base.dmi'); I.Blend(icon('over.dmi'), ICON_OVERLAY, 5, 9); ddmi_add("over_icon_xy", I)
	I = icon('base.dmi'); I.Blend(icon('over.dmi'), ICON_UNDERLAY); ddmi_add("under_icon", I)
	I = icon('base.dmi'); I.Blend(icon('over.dmi'), ICON_MULTIPLY); ddmi_add("mul_icon", I)
	I = icon('base.dmi'); I.Blend(icon('over.dmi'), ICON_ADD); ddmi_add("add_icon", I)
	I = icon('base.dmi'); I.Blend(icon('over.dmi'), ICON_SUBTRACT); ddmi_add("sub_icon", I)
	I = icon('base.dmi'); I.Blend(icon('over.dmi'), ICON_AND); ddmi_add("and_icon", I)
	I = icon('base.dmi'); I.Blend(icon('over.dmi'), ICON_OR); ddmi_add("or_icon", I)
	I = icon('base.dmi', "dirs"); I.Blend(icon('over.dmi', "o2"), ICON_OVERLAY, -4, 3); ddmi_add("over_dirs", I)
	I = icon('base.dmi', "dirs"); I.Insert(icon('over.dmi'), "new", SOUTH, 1, 0, 3); ddmi_add("insert", I)
	I = icon('base.dmi', "dirs"); I.Insert(icon('over.dmi', "o2"), "dirs", EAST); ddmi_add("insert_dir", I)
	I = icon('base.dmi', "anim"); I.Insert(icon('over.dmi'), "anim", frame = 2, delay = 7); ddmi_add("insert_frame", I)
	I = icon('base.dmi', "dirs"); I.Crop(5, 3, 24, 30); ddmi_add("crop", I)
	I = icon('base.dmi', "dirs"); I.Crop(-3, -3, 40, 36); ddmi_add("crop_out", I)
	I = icon('base.dmi', "dirs"); I.Scale(48, 20); ddmi_add("scale", I)
	I = icon('base.dmi', "dirs"); I.Scale(16, 16); ddmi_add("scale_down", I)
	I = icon('base.dmi', "dirs"); I.Scale(45, 37); ddmi_add("scale_odd", I)
	I = icon('base.dmi', ""); I.Scale(480, 480); ddmi_add("big", I)
	I = icon('base.dmi', "dirs"); I.Turn(90); ddmi_add("turn90", I)
	I = icon('base.dmi', "dirs"); I.Turn(-90); ddmi_add("turn270", I)
	I = icon('base.dmi', "dirs"); I.Turn(180); ddmi_add("turn180", I)
	I = icon('base.dmi', "dirs"); I.Turn(45); ddmi_add("turn45", I)
	I = icon('base.dmi', "dirs"); I.Turn(30, 1); ddmi_add("turn30aa", I)
	I = icon('base.dmi', "dirs"); I.Flip(EAST); ddmi_add("flip_e", I)
	I = icon('base.dmi', "dirs"); I.Flip(NORTH); ddmi_add("flip_n", I)
	I = icon('base.dmi', "dirs"); I.Flip(NORTHEAST); ddmi_add("flip_ne", I)
	I = icon('base.dmi', "dirs"); I.Shift(EAST, 5); ddmi_add("shift", I)
	I = icon('base.dmi', "dirs"); I.Shift(NORTHWEST, 7, 1); ddmi_add("shift_wrap", I)
	I = icon('base.dmi', "dirs"); I.SwapColor(rgb(255, 235, 0), rgb(0, 0, 0)); ddmi_add("swap", I)
	I = icon('base.dmi', "dirs"); I.SwapColor(rgb(255, 215, 0, 255), rgb(1, 2, 3, 4)); ddmi_add("swap_rgba", I)
	I = icon('base.dmi', "dirs"); I.SwapColor("#ffd700", null); ddmi_add("swap_null", I)
	I = icon('base.dmi', "dirs"); I.DrawBox(rgb(10, 200, 30), 3, 4, 12, 20); ddmi_add("box", I)
	I = icon('base.dmi', "dirs"); I.DrawBox(null, 20, 20, 25); ddmi_add("box_clear", I)
	I = icon('base.dmi', "dirs"); I.MapColors(0.3, 0.3, 0.3, 0.59, 0.59, 0.59, 0.11, 0.11, 0.11, 0, 0, 0); ddmi_add("map", I)
	I = icon('base.dmi', "dirs"); I.MapColors(0.5, 0, 0, 0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0.5, 0.1, 0.2, 0.3, 0.1); ddmi_add("map_rgba", I)
	I = icon('base.dmi', "dirs"); I.SetIntensity(1.5, 0.5, 2); ddmi_add("intensity", I)
	I = icon('base.dmi', "anim"); I.Blend(rgb(255, 0, 0), ICON_MULTIPLY); I.Turn(90); I.Shift(SOUTH, 2); I.Crop(1, 1, 30, 30); ddmi_add("chain", I)
	var/icon/J = icon('base.dmi', "dirs"); J.Flip(WEST)
	I = icon(J, dir = NORTH); ddmi_add("of_icon", I)
	J = icon('over.dmi'); J.Scale(16, 24)
	I = icon('base.dmi', "dirs"); I.Insert(J, "small"); ddmi_add("insert_small", I)
	I = icon('base.dmi', "dirs"); I.Blend(J, ICON_OVERLAY, 20, 12); ddmi_add("blend_small", I)
	J = icon('over.dmi', "o2"); J.Scale(40, 40)
	I = icon('base.dmi', ""); I.Blend(J, ICON_MULTIPLY); ddmi_add("blend_big", I)
	I = icon('base.dmi', ""); I.Insert(icon('over.dmi', "o2"), ""); ddmi_add("insert_dirs", I)
	I = icon('base.dmi', ""); I.Insert(icon('over.dmi'), ""); ddmi_add("insert_same", I)
	I = icon('base.dmi'); I.Insert(icon('over.dmi', "o2"), "dirs"); ddmi_add("insert_named", I)
	I = icon('base.dmi', "eight"); I.Insert(icon('over.dmi'), "eight", NORTHWEST, 3); ddmi_add("insert_nw", I)
	I = icon('base.dmi', "dirs"); I.Crop(1, 1, 32, 16); I.Turn(90); ddmi_add("turn_rect", I)
	I = icon('base.dmi', "anim"); I.Crop(3, 3, 20, 20); I.Shift(EAST, 3, 1); ddmi_add("anim_crop", I)
	I = icon('base.dmi', "eight"); I.Flip(SOUTHWEST); I.Shift(SOUTHEAST, 4); ddmi_add("eight_ops", I)
	I = icon('base.dmi', "dirs"); I.Blend(icon('base.dmi', "anim"), ICON_ADD); ddmi_add("grow_frames", I)
	I = icon('base.dmi', "anim"); I.Insert(icon('over.dmi'), "anim", frame = 2, delay = 2.5); ddmi_add("insert_fdelay", I)
	I = icon('base.dmi', "dirs"); I.SetIntensity(0.5); ddmi_add("intensity1", I)
	I = icon('base.dmi', "dirs"); I.Shift(WEST, -3); ddmi_add("shift_neg", I)
	I = icon('base.dmi', "dirs"); I.Scale(64, 64); ddmi_add("scale_2x", I)
	I = icon('base.dmi', "eight"); I.Turn(-45); ddmi_add("turn_eight", I)
	ddmi_add("extract_1dir", icon('base.dmi', "", NORTH))
	ddmi_add("extract_frame3", icon('base.dmi', "dirs", frame = 3))
	I = icon('base.dmi', "dirs"); I.MapColors(rgb(76, 76, 76), rgb(150, 150, 150), rgb(29, 29, 29), rgb(10, 0, 0)); ddmi_add("map_rgb", I)
	// not seeker's: one built from an icon that is already a resource made at run
	// time, so its op list names that resource, and a .dmi read at run time,
	// which is a whole file rather than an op list
	I = icon(mul_col.icon); I.Turn(90); ddmi_add("of_resource", I)
	ddmi_obj("file_at_run_time", fcopy_rsc(file("flat/mul_col.dmi")), "flat/mul_col.dmi")

/world/New()
	..()
	spawn(1)
		run_playback()
		text2file(json_encode(facts), "playback.json")
		world.log << "PLAYBACK DONE"
		del(world)

/world/Del()
	replay_recorder_stop()
	..()

/proc/run_playback()
	// steps east, into the locker, back out, then west, and over again
	var/mob/walker/locker_walker = new(locate(4, 4, 1))
	var/obj/locker/locker = new(locate(10, 4, 1))
	// one tile every 4 ticks at glide_size 8 (32 px / 8 px a tick), so its
	// glide is one unbroken slide
	var/mob/walker/slow_walker = new(locate(4, 8, 1))
	slow_walker.glide_size = 8
	var/mob/walker/upstairs = new(locate(5, 8, 2))

	// an arrow showing a far turf, with the mark standing on it, and an obj
	// that is nowhere
	var/obj/thing/holder = new(locate(3, 3, 1))
	var/turf/far = locate(20, 12, 1)
	new /obj/thing/mark(far)
	var/obj/thing/mark/nowhere = new
	holder.vis_contents += far
	holder.vis_contents += nowhere
	facts["vis"] = list("holder" = ref_id(holder), "far_cell" = ref_id(far), "nowhere" = ref_id(nowhere))

	var/obj/thing/changed = new(locate(12, 12, 1))

	ddmi_make()
	// what a mob's generated clothing looks like to the recorder: an overlay
	// whose icon was made at run time
	var/mob/walker/dressed = new(locate(20, 14, 2))
	var/icon/coat = icon('base.dmi', "dirs")
	coat.Blend(rgb(0, 128, 255), ICON_MULTIPLY)
	dressed.overlays += coat
	facts["overlay"] = list("slot" = ref_id(dressed))
	// flicked at tick 70 with an icon of one color, which the obj's own icon
	// does not have
	var/obj/thing/mark/flashed = new(locate(14, 12, 1))
	var/icon/flash = icon('thing.dmi', "mark")
	flash.DrawBox(rgb(255, 0, 255), 1, 1, 32, 32)
	// animated from tick 80: a linear fade fast enough to change visibly inside
	// one 50 ms tick, a delayed turn with a parallel shift, and a loop that
	// ANIMATION_END_LOOP stops at tick 83
	var/obj/thing/mark/faded = new(locate(18, 2, 1))
	var/obj/thing/mark/turned = new(locate(20, 2, 1))
	var/obj/thing/mark/looped = new(locate(22, 2, 1))
	var/loop_start

	fdel("playback.replay")
	var/error = replay_recorder_start("playback.replay", icon_pack = "")
	if(error)
		world.log << "PLAYBACK START FAILED: [error]"
		return
	replay_recorder_client("login", "alice")
	control("alice", locker_walker)
	replay_recorder_client("login", "bob")
	control("bob", slow_walker)
	// his second mob (upstairs) is left as it looks
	replay_recorder_mob_name(slow_walker, "Bob Custom")

	for(var/tick in 1 to 240)
		switch(tick)
			if(10)
				chat(list("alice"), "say", "hi alice", "<b>hi</b> alice")
			if(20)
				chat(list("bob"), "say", "hi bob", "")
			if(30)
				chat(list(), "ooc", "", "<i>everyone</i> hello", TRUE)
			if(40)
				chat(list("alice", "bob"), "say", "both", "")
			if(50)
				chat(list("alice"), "warning", "", "<span class='warning'>careful</span>")
			if(60)
				changed.icon_state = "flash"
				replay_recorder_mark("icon [ref_id(changed)]")
			if(70)
				flick(flash, flashed)
				facts["flick"] = list("slot" = ref_id(flashed), "x" = flashed.x, "y" = flashed.y)
			if(80)
				animate(faded, alpha = 0, time = 2)
				animate(turned, transform = turn(matrix(), 90), time = 10, delay = 4)
				animate(turned, pixel_y = 6, time = 6, delay = 2, flags = ANIMATION_PARALLEL)
				animate(looped, pixel_x = 4, time = 4, loop = -1)
				loop_start = world.time
				facts["anim"] = list("faded" = ref_id(faded), "turned" = ref_id(turned), "looped" = ref_id(looped), "time" = world.time, "x" = faded.x, "y" = faded.y, "fade_time" = 2)
			if(83)
				animate(looped, pixel_x = 0, time = 2, flags = ANIMATION_END_LOOP)
				var/list/anim = facts["anim"]
				anim["end_loop_time"] = world.time
				anim["end_loop_start"] = loop_start + -round(-(world.time - loop_start) / 4) * 4
			if(100)
				control("bob", upstairs)
			if(160)
				players -= "alice"
				replay_recorder_client("logout", "alice")
			if(200)
				chat(list("bob"), "say", "late bob", "")

		// 16 ticks a lap: 5 east, 3 in the locker, out, 5 west, 2 standing
		switch((tick - 1) % 16)
			if(0 to 4)
				step(locker_walker, EAST)
			if(5)
				locker_walker.loc = locker
			if(8)
				locker_walker.loc = locker.loc
			if(9 to 13)
				step(locker_walker, WEST)
		if(tick % 4 == 0)
			step(slow_walker, (tick % 64) < 32 ? EAST : WEST)
		step(upstairs, (tick % 20) < 10 ? EAST : WEST)

		for(var/ckey in list("alice", "bob"))
			var/turf/at = turf_of(players[ckey])
			replay_recorder_mark(at ? "[ckey] [at.x],[at.y],[at.z]" : "[ckey] offline")
		sleep(world.tick_lag)

	replay_recorder_stop()
