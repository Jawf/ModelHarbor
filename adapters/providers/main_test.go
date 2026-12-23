package main

import (
	"net/url"
	"testing"
)

func TestRegistry(t *testing.T) {
	for _, id := range []string{"workbuddy", "workbuddy-intl", "trae", "trae-legacy", "qoder-intl", "qwen", "qwenwork", "doubao"} {
		p := selectProvider(id, nil)
		want := id
		if id == "trae-legacy" {
			want = "trae"
		}
		if p == nil || p.ID() != want {
			t.Errorf("unexpected adapter for %s", id)
		}
	}
	if selectProvider("unknown", nil) != nil {
		t.Fatal("unexpected adapter")
	}
}
func TestCallbackBinding(t *testing.T) {
	for _, q := range []string{"", "login_trace_id=other", "loginTraceID=x&login_trace_id=y", "login_trace_id=x&login_trace_id=y"} {
		v, _ := url.ParseQuery(q)
		if validTrace(v, "x") {
			t.Fatal("ambiguous trace accepted")
		}
	}
	if !validTrace(url.Values{"loginTraceID": {"x"}}, "x") {
		t.Fatal("trace rejected")
	}
}
