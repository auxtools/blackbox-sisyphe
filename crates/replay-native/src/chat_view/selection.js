// The offscreen view gets positions in CSS pixels. Let WebKit find the
// character under the pointer, including in styled and wrapped messages.
const feed = document.getElementById('chat');
const selection = document.getSelection();

chat.select = (x, y, action) => {
	if (action === 'extend') {
		const outside = y - Math.max(0, Math.min(innerHeight, y));
		if (outside) feed.scrollTop += Math.max(-20, Math.min(20, outside));
	}
	const caret = document.caretRangeFromPoint(
		Math.max(1, Math.min(innerWidth - 1, x)),
		Math.max(1, Math.min(innerHeight - 1, y)),
	);
	if (!caret || !feed.contains(caret.startContainer)) return;
	if (action === 'extend') {
		if (selection.anchorNode) selection.extend(caret.startContainer, caret.startOffset);
		return;
	}
	selection.collapse(caret.startContainer, caret.startOffset);
	if (action === 'word') {
		selection.modify('move', 'backward', 'word');
		selection.modify('extend', 'forward', 'word');
	}
};

// replaceChildren detaches even the rows show() reuses. Keep both ends,
// including the direction of a drag, while those rows stay in the feed.
chat.show = (payload) => {
	const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
	show(payload);
	if (anchorNode !== feed && focusNode !== feed && feed.contains(anchorNode) && feed.contains(focusNode)) {
		selection.setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset);
	}
};
