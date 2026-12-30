// What sprite.wgsl reads its sprites and color steps through, where the device
// has storage buffers. sprite_tables_gl.wgsl is the same pair for WebGL2.

@group(0) @binding(1) var<storage, read> sprites: array<Sprite>;
@group(0) @binding(2) var<storage, read> steps: array<Step>;

fn sprite_at(i: u32) -> Sprite {
	return sprites[i];
}

fn step_at(i: u32) -> Step {
	return steps[i];
}
