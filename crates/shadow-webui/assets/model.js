// shadow Web UI — timeline model (pure data, zero DOM).
//
// The model is the single source of truth for the transcript: a list of
// turns, each holding ordered blocks. Rendering reads this and reconciles the
// DOM against it; nothing here touches the document, which is what lets the
// control plane survive a trim (the old design stored DOM nodes inside
// `pendingApproval` / `toolCards`, so "the node was trimmed away" was
// indistinguishable from "the state is gone").
//
// Block vocabulary is the Phase 2 subset. Phase 4 adds the markdown and
// tool-projection faces on top of the same block kinds; the kinds themselves
// are stable so the renderer keeps one switch.
(function (global) {
  "use strict";

  // One block of a turn. `id` is the reconciliation key: the renderer looks a
  // node up by it, and a block never changes identity once created.
  //
  // kind: "user" | "assistant" | "reasoning" | "tool" | "notice" | "error"
  function makeBlock(id, kind, data) {
    return { id: id, kind: kind, data: data || {} };
  }

  // A turn is one prompt→completion arc. `state` flips to "settled" on the
  // turn boundary; a running turn is never folded away by the window.
  //
  // `usage` is the turn's `turn_usage` report (cache hit/miss + completion).
  // It lives on the TURN, not as a block: it describes the whole arc, and a
  // block would be folded away with the rest of the body — the cache-hit rate
  // is the one number the operator must always be able to see.
  function makeTurn(id) {
    return {
      id: id,
      state: "running",
      blocks: [],
      seq: null,
      usage: null,
      startedAt: Date.now()
    };
  }

  function create() {
    var nextId = 1;
    var timeline = {
      turns: [],
      current: null,
      // Turns kept in the rendered window. The MODEL keeps every turn (a
      // string is cheap and Phase 3 will page real history); the window only
      // decides what the renderer walks. That is what makes "earlier turns
      // folded" an explicit, reversible affordance instead of silent loss.
      windowTurns: 30,
      // Shown above the window when the model holds more turns than it shows.
      foldedCount: 0
    };

    function newBlockId() {
      var id = "b" + nextId;
      nextId += 1;
      return id;
    }

    // Returns the running turn, opening one when the stream has none. A
    // `turn_started` frame normally opens it; a tool/text frame arriving
    // first (a reconnect into a live turn) must still land somewhere.
    function ensureCurrent(turnId) {
      if (timeline.current === null) {
        var turn = makeTurn(turnId || "t" + (timeline.turns.length + 1));
        timeline.turns.push(turn);
        timeline.current = turn;
      }
      return timeline.current;
    }

    function startTurn(turnId, seq) {
      // A new turn boundary always closes the previous one: two turns must
      // never merge, which is the defect the old `closeAssistantBlock` papered
      // over at the DOM level.
      if (timeline.current !== null && timeline.current.state === "running") {
        timeline.current.state = "settled";
      }
      var turn = makeTurn(turnId || "t" + (timeline.turns.length + 1));
      turn.seq = typeof seq === "number" ? seq : null;
      timeline.turns.push(turn);
      timeline.current = turn;
      return turn;
    }

    function settleTurn(turnId, seq) {
      var turn = timeline.current;
      if (turn === null && typeof turnId === "string" && turnId !== "") {
        // The boundary can arrive for a turn this client opened late.
        turn = ensureCurrent(turnId);
      }
      if (turn === null) {
        return null;
      }
      turn.state = "settled";
      if (typeof seq === "number") {
        turn.seq = seq;
      }
      timeline.current = null;
      return turn;
    }

    // `at` stamps a user prompt's arrival. A REPLAYED prompt must carry the
    // event's own timestamp (the caller passes it), because stamping "now"
    // would relabel an old conversation as this morning's.
    function push(kind, data, turnId) {
      var turn = ensureCurrent(turnId);
      var block = makeBlock(newBlockId(), kind, data);
      if (kind === "user" && typeof block.data.at !== "number") {
        block.data.at = Date.now();
      }
      turn.blocks.push(block);
      return block;
    }

    // Text and reasoning live in one growing string per block: appending to a
    // string is what keeps a 500-delta turn at one DOM write per frame, not
    // one per delta.
    function appendText(kind, text, turnId) {
      var turn = ensureCurrent(turnId);
      var last = turn.blocks.length > 0 ? turn.blocks[turn.blocks.length - 1] : null;
      if (last !== null && last.kind === kind && last.data.open === true) {
        last.data.text += text;
        return last;
      }
      var block = makeBlock(newBlockId(), kind, { text: text, open: true });
      turn.blocks.push(block);
      return block;
    }

    // Closes the streaming block so the next delta opens a fresh one. Called
    // at every boundary that can separate two logical texts: a tool call, a
    // turn end, an error.
    function closeStreaming() {
      var turn = timeline.current;
      if (turn === null) {
        return;
      }
      var last = turn.blocks.length > 0 ? turn.blocks[turn.blocks.length - 1] : null;
      if (last !== null && last.data.open === true) {
        last.data.open = false;
      }
    }

    // Finds a tool block by call id. Tool state lives in the block's data, so
    // a settle finds it after any number of frames without storing a node.
    function findToolBlock(callId) {
      for (var i = timeline.turns.length - 1; i >= 0; i -= 1) {
        var blocks = timeline.turns[i].blocks;
        for (var j = blocks.length - 1; j >= 0; j -= 1) {
          if (blocks[j].kind === "tool" && blocks[j].data.callId === callId) {
            return blocks[j];
          }
        }
      }
      return null;
    }

    // The subagent row for one subagent id. Like tool state, the lifecycle
    // facts live on the block, so start/usage/stop find each other without
    // the renderer remembering nodes.
    function findSubagentBlock(subagentId) {
      for (var i = timeline.turns.length - 1; i >= 0; i -= 1) {
        var blocks = timeline.turns[i].blocks;
        for (var j = blocks.length - 1; j >= 0; j -= 1) {
          if (blocks[j].kind === "subagent" && blocks[j].data.subagentId === subagentId) {
            return blocks[j];
          }
        }
      }
      return null;
    }

    // The turns the renderer walks: the tail of the model, plus whatever is
    // still running (a long-running turn must never be folded out from under
    // the operator).
    //
    // Returns `{ from, turns, hidden }` where `from` is the index of the first
    // shown turn, so the renderer can label the folded head with a count.
    function windowed() {
      var all = timeline.turns;
      var hidden = Math.max(0, all.length - timeline.windowTurns);
      timeline.foldedCount = hidden;
      return { from: hidden, turns: all.slice(hidden), hidden: hidden };
    }

    // Grows the rendered window by `count` turns (the "earlier" affordance).
    // The window NEVER shrinks on its own: a reader who asked to see more must
    // not have it taken away by the next frame.
    function expandWindow(count) {
      var step = typeof count === "number" && count > 0 ? count : 1;
      timeline.windowTurns += step;
      return timeline.windowTurns;
    }

    // Records the turn's usage report. The cache-hit rate is computed HERE
    // (one place) so the renderer and any future panel agree: a ratio derived
    // twice is a ratio that eventually disagrees.
    function setUsage(usage, turnId) {
      var turn = ensureCurrent(turnId);
      if (usage === null || typeof usage !== "object") {
        return turn;
      }
      var hit = typeof usage.prompt_cache_hit_tokens === "number" ? usage.prompt_cache_hit_tokens : 0;
      var miss = typeof usage.prompt_cache_miss_tokens === "number" ? usage.prompt_cache_miss_tokens : 0;
      var completion =
        typeof usage.completion_tokens === "number" ? usage.completion_tokens : 0;
      var prompt = hit + miss;
      turn.usage = {
        hit: hit,
        miss: miss,
        prompt: prompt,
        completion: completion,
        // `null` when the provider reported no prompt tokens at all: 0/0 is
        // not "0% hit", it is "unknown", and showing 0% would look like a
        // cache failure that never happened.
        cacheHitRate: prompt === 0 ? null : hit / prompt
      };
      return turn;
    }

    // Drops every turn. History replay calls this before rebuilding from the
    // file window: patching on top of live-rendered blocks would double every
    // turn the file also carries.
    function reset() {
      timeline.turns = [];
      timeline.current = null;
      nextId = 1;
    }

    // Removes one turn by id; returns whether it was there. The top-up path
    // uses it to drop the half-rendered live version of a turn before the
    // file version is replayed (a reconnect mid-turn leaves only the frames
    // that were broadcast, which is a subset of what the file holds).
    function removeTurn(turnId) {
      for (var i = 0; i < timeline.turns.length; i += 1) {
        if (timeline.turns[i].id === turnId) {
          var removed = timeline.turns[i];
          timeline.turns.splice(i, 1);
          if (timeline.current === removed) {
            timeline.current = null;
          }
          return true;
        }
      }
      return false;
    }

    // The turn with this id, or null.
    function findTurn(turnId) {
      for (var i = 0; i < timeline.turns.length; i += 1) {
        if (timeline.turns[i].id === turnId) {
          return timeline.turns[i];
        }
      }
      return null;
    }

    return {
      timeline: timeline,
      ensureCurrent: ensureCurrent,
      startTurn: startTurn,
      settleTurn: settleTurn,
      push: push,
      appendText: appendText,
      closeStreaming: closeStreaming,
      findToolBlock: findToolBlock,
      findSubagentBlock: findSubagentBlock,
      setUsage: setUsage,
      reset: reset,
      removeTurn: removeTurn,
      findTurn: findTurn,
      windowed: windowed,
      expandWindow: expandWindow
    };
  }

  global.ShadowModel = { create: create };
})(window);
