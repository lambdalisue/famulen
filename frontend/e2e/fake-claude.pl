#!/usr/bin/env perl
# A stand-in for Claude Code in the browser tests: each message the owner
# sends becomes one short turn that ends without calling a tool, except that a
# message holding `e2e-bash` first asks to run Bash, one holding `e2e-asks`
# asks so and waits for the answer, one holding
# `e2e-work` searches the web as the test lets it, one holding
# `e2e-long-bash` to run many lines of it, one holding `e2e-plan`
# tells of a plan and writes until the test lets it end, one holding
# `e2e-logged-out` fails as Claude Code does once logged out, one holding
# `e2e-rich` writes as it goes, keeps a timeline, runs tests and changes a
# file, waiting where the test lets it on, and one holding `e2e-hold` goes
# on until it is stopped.
#
# Asked once for a dream plan (--json-schema with the dream's prompt), it
# forgets the long-term item whose id starts with `e2e-done`, so a night with
# a commit and a reason can be seen; asked to tidy records, it makes a
# task of those titled `e2e-todo` and doubts those titled `e2e-stale`; any
# other one-shot call gets no answer. Asked for the account's usage, it tells
# limits that reset a few hours and a few days from now. Asked of its login, it
# is logged in unless a test made it otherwise with `claude-logged-out` in the
# gates; it logs in again with the code `e2e-code`.
use strict;
use warnings;
$| = 1;

# Go on once a test lets it, or after a while when none does.
sub gate {
    my $file = "$ENV{E2E_GATES}/$_[0]";
    for (1 .. 1000) {
        return if unlink $file;
        select undef, undef, undef, 0.02;
    }
}

if (@ARGV >= 2 && $ARGV[0] eq "auth" && $ARGV[1] eq "status") {
    if (-e "$ENV{E2E_GATES}/claude-logged-out") {
        print qq({"loggedIn":false,"authMethod":"none"}\n);
        exit 1;
    }
    print qq({"loggedIn":true,"authMethod":"claude.ai","loginExpiresAt":4102444800000}\n);
    exit 0;
}
if (@ARGV >= 2 && $ARGV[0] eq "auth" && $ARGV[1] eq "login") {
    print "\e[4mhttps://claude.ai/oauth/authorize?state=e2e\e[24m\n\nPaste code here if prompted > ";
    my $code = <STDIN> // "";
    $code =~ s/\s+\z//;
    if ($code ne "e2e-code") {
        print "\nOAuth error: Invalid code\n";
        exit 1;
    }
    unlink "$ENV{E2E_GATES}/claude-logged-out";
    print "\nLogin successful.\n";
    exit 0;
}
if (grep { $_ eq "--json-schema" } @ARGV) {
    my $prompt = do { local $/; <STDIN> } // "";
    if ($prompt =~ /^Records to look at/) {
        my @records;
        while ($prompt =~ /<record>.*?\nid: (\w+)\n.*?\n# (e2e-todo|e2e-stale).*?<\/record>/gs) {
            my ($id, $verdict, $kind) = ($1, $2 eq "e2e-todo" ? "task" : "suspect", "memos");
            push @records, qq({"record":"records/$kind/$id","verdict":"$verdict","reason":"e2e-why"});
        }
        my $answer = '{"records":[' . join(",", @records) . ']}';
        print qq({"type":"result","subtype":"success","is_error":false,"result":"","structured_output":$answer,"usage":{"input_tokens":1,"output_tokens":1}}\n);
        exit 0;
    }
    exit 0 unless $prompt =~ /^Notes in the inbox:/;
    my @edits = map { qq({"op":"forget","id":"$_","reason":"e2eで済んだ"}) } ($prompt =~ /\{id: (e2e-done[\w-]*)/g);
    my $plan = '{"edits":[' . join(",", @edits) . '],"settled":[]}';
    print qq({"type":"result","subtype":"success","is_error":false,"result":"","structured_output":$plan,"usage":{"input_tokens":1,"output_tokens":1}}\n);
    exit 0;
}
if (grep { $_ eq "--no-session-persistence" } @ARGV) {
    my $asked = <STDIN> // "";
    if ($asked =~ /"get_usage"/) {
        # The account's limits: the session's resets a little over four hours
        # from now, and the week's is near its end.
        my $at = sub { my @t = gmtime(time + $_[0]); sprintf "%04d-%02d-%02dT%02d:%02d:%02d+00:00", $t[5] + 1900, $t[4] + 1, @t[3, 2, 1, 0] };
        my ($session, $week) = ($at->(4 * 3600 + 15 * 60), $at->(2 * 86400 + 3 * 3600 + 30 * 60));
        print qq({"type":"control_response","response":{"subtype":"success","request_id":"famulen","response":{"rate_limits":{"limits":[)
            . qq({"kind":"session","percent":12,"severity":"normal","resets_at":"$session"},)
            . qq({"kind":"weekly_all","percent":86,"severity":"warning","resets_at":"$week"},)
            . qq({"kind":"weekly_scoped","percent":0,"severity":"normal","resets_at":"$week","scope":{"model":{"display_name":"Fable"}}}]}}}}\n);
        exit 0;
    }
    exit 0 unless $asked =~ /"initialize"/;
    my @models = (
        [default => "Default"], [opus => "Opus 5.5"], [sonnet => "Sonnet 5.5"],
        [haiku => "Haiku 5.5"], ["claude-opus-5" => "Opus 5"],
    );
    my $models = join ",", map { qq({"value":"$_->[0]","displayName":"$_->[1]"}) } @models;
    print qq({"type":"control_response","response":{"subtype":"success","response":{"models":[$models]}}}\n);
    exit 0;
}
my $started = 0;
while (my $line = <STDIN>) {
    next unless $line =~ /"type":"user"/;
    $line =~ s{\\n> .*?(?=\\n)}{}g; # quoted for context, said to another turn
    print qq({"type":"system","subtype":"init","session_id":"e2e","tools":["Bash","Read"]}\n) unless $started++;
    print qq({"type":"control_request","request_id":"e2e-bash","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}}\n)
      if $line =~ /e2e-bash/;
    if ($line =~ /e2e-asks/) {
        print qq({"type":"control_request","request_id":"e2e-asks","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}}\n);
        <STDIN>;
    }
    print qq({"type":"control_request","request_id":"e2e-long-bash","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"), "ls\\n" x 60, qq(rm e2e-last"}}}\n)
      if $line =~ /e2e-long-bash/;
    if ($line =~ /e2e-work/) {
        gate("search");
        print qq({"type":"assistant","message":{"id":"w","content":[{"type":"tool_use","id":"w1","name":"WebSearch","input":{"query":"x"}}]}}\n);
        gate("found");
        print qq({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"w1","content":"x"}]}}\n);
        gate("end");
    }
    if ($line =~ /e2e-logged-out/) {
        open my $out, ">", "$ENV{E2E_GATES}/claude-logged-out";
        close $out;
        print qq({"type":"result","subtype":"success","is_error":true,"result":"Not logged in \xc2\xb7 Please run /login","session_id":"e2e","usage":{"input_tokens":0,"output_tokens":0}}\n);
        next;
    }
    sleep 600 if $line =~ /e2e-hold/;
    if ($line =~ /e2e-rich/) {
        my $delta = sub { qq({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"$_[0]"}}}\n) };
        my $timeline = sub {
            my ($n, $ops) = @_;
            print qq({"type":"control_request","request_id":"e2e-t$n","request":{"subtype":"mcp_message","server_name":"famulen","message":{"jsonrpc":"2.0","id":$n,"method":"tools/call","params":{"name":"timeline_tasks","arguments":{"ops":$ops}}}}}\n);
            <STDIN>;
        };
        $timeline->(1, '[{"op":"add","id":"g","title":"ログインを直す","status":"in_progress"},{"op":"add","id":"t","parent":"g","title":"テストを流す","weight":2,"status":"in_progress","description":"cargo test で今の様子を見る"},{"op":"add","id":"e","parent":"g","title":"直す"}]');
        gate("open");
        print qq({"type":"stream_event","event":{"type":"message_start","message":{"id":"r1"}}}\n), $delta->("テストを"), $delta->("流して");
        gate("half");
        print $delta->("確かめる。"), qq({"type":"assistant","message":{"id":"r1","content":[{"type":"text","text":"テストを流して確かめる。"}],"usage":{"input_tokens":1200,"cache_read_input_tokens":800,"output_tokens":40}}}\n);
        print qq({"type":"assistant","message":{"id":"r2","content":[{"type":"tool_use","id":"b1","name":"Bash","input":{"command":"cargo test -p login"}}]}}\n);
        print qq({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b1","is_error":true,"content":"test login::again ... FAILED\\ntest result: FAILED. 11 passed; 1 failed"}]}}\n);
        $timeline->(2, '[{"op":"update","id":"t","status":"completed","note":"1 つ落ちる"},{"op":"update","id":"e","status":"in_progress"}]');
        print qq({"type":"assistant","message":{"id":"r3","content":[{"type":"tool_use","id":"e1","name":"Edit","input":{"file_path":"/src/login.rs","old_string":"retry(1)","new_string":"retry(2)"}}]}}\n);
        print qq({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e1","content":"ok"}]},"tool_use_result":{"filePath":"/src/login.rs","structuredPatch":[{"oldStart":10,"oldLines":3,"newStart":10,"newLines":3,"lines":[" fn login() {","-    retry(1)","+    retry(2)"," }"]}]}}\n);
        print qq({"type":"assistant","message":{"id":"r4","content":[{"type":"tool_use","id":"b2","name":"Bash","input":{"command":"cargo test -p login"}}]}}\n);
        print qq({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b2","content":"test result: ok. 12 passed; 0 failed"}]}}\n);
        $timeline->(3, '[{"op":"update","id":"e","status":"completed"},{"op":"update","id":"g","status":"completed"}]');
        gate("rich");
        print qq({"type":"assistant","message":{"id":"r5","content":[{"type":"text","text":"直した。12 のテストが通る。"}],"usage":{"input_tokens":2400,"output_tokens":30}}}\n);
    }
    if ($line =~ /e2e-plan/) {
        print qq({"type":"assistant","message":{"id":"p","content":[{"type":"text","text":"まず読む"}]}}\n);
        print qq({"type":"assistant","message":{"id":"p","content":[{"type":"tool_use","name":"TodoWrite","input":{"todos":[{"content":"読む","status":"completed"},{"content":"書く","status":"in_progress"}]}}]}}\n);
        gate("written");
        print qq({"type":"assistant","message":{"id":"p","content":[{"type":"text","text":"書き終えた"}]}}\n);
    }
    print qq({"type":"result","subtype":"success","is_error":false,"session_id":"e2e","usage":{"input_tokens":1,"output_tokens":1}}\n);
}
