// Single-operation adapter. Only stdin/stdout carry private account data.
package main

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"io"
	"modelharbor/adapters/providers/internal/model"
	"modelharbor/adapters/providers/internal/provider"
	"modelharbor/adapters/providers/internal/provider/doubao"
	"modelharbor/adapters/providers/internal/provider/qoder"
	"modelharbor/adapters/providers/internal/provider/qwen"
	"modelharbor/adapters/providers/internal/provider/qwenwork"
	"modelharbor/adapters/providers/internal/provider/trae"
	"modelharbor/adapters/providers/internal/provider/workbuddy"
	"net"
	"net/http"
	"net/url"
	"os"
	"strconv"
	"strings"
	"time"
)

func selectProvider(id string, limits *limits) provider.Provider {
	var qwenLimit, imageLimit, videoLimit int64
	if limits != nil {
		qwenLimit, imageLimit, videoLimit = limits.QwenDaily, limits.DoubaoImage, limits.DoubaoVideo
	}
	switch id {
	case "workbuddy":
		return workbuddy.New("cn")
	case "workbuddy-intl":
		return workbuddy.New("global")
	case "qwen":
		return qwen.New(qwenLimit)
	case "trae", "trae-legacy":
		return trae.New()
	case "qoder-intl":
		return qoder.New("intl")
	case "qwenwork":
		return qwenwork.New()
	case "doubao":
		return doubao.New(imageLimit, videoLimit)
	}
	return nil
}

type limits struct {
	QwenDaily   int64 `json:"qwen_daily,omitempty"`
	DoubaoImage int64 `json:"doubao_image,omitempty"`
	DoubaoVideo int64 `json:"doubao_video,omitempty"`
}

type counters struct {
	Day      string           `json:"day,omitempty"`
	Chats    int64            `json:"chats,omitempty"`
	Images   int64            `json:"images,omitempty"`
	Videos   int64            `json:"videos,omitempty"`
	ByModel  map[string]int64 `json:"by_model,omitempty"`
	QwenUsed int64            `json:"qwen_used,omitempty"`
}

type request struct {
	ID, Op, Token string
	Mode          string    `json:"mode,omitempty"`
	SessionKey    string    `json:"session_key,omitempty"`
	Limits        *limits   `json:"limits,omitempty"`
	Counters      *counters `json:"counters,omitempty"`
	TasksEnabled  bool      `json:"tasks_enabled,omitempty"`
	Account       *model.Account
	Body          json.RawMessage
}

func emit(v any) {
	if json.NewEncoder(os.Stdout).Encode(v) != nil {
		os.Exit(1)
	}
}
func main() {
	var in request
	if json.NewDecoder(os.Stdin).Decode(&in) != nil {
		return
	}
	p := selectProvider(in.ID, in.Limits)
	if p == nil {
		return
	}
	a := in.Account
	if in.Counters != nil {
		seedCounters(p, a, in.Counters)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Minute)
	defer cancel()
	switch in.Op {
	case "login":
		if in.ID == "qwen" {
			return
		}
		a = login(ctx, p, in.ID, in.Mode)
	case "import":
		token := strings.TrimSpace(in.Token)
		switch in.ID {
		case "qwen":
			raw, _ := json.Marshal(map[string]string{"token": token})
			token = string(raw)
		case "qoder-intl":
			token = "global:" + strings.TrimPrefix(token, "global:")
		}
		var err error
		a, err = p.ImportCredential(ctx, token)
		if err != nil {
			emitProviderError(err, nil, 0)
			return
		}
	case "models", "chat", "image", "quota", "checkin", "tasks", "refresh", "video_create", "video_poll":
		if a == nil || a.Provider != p.ID() {
			return
		}
		updated, err := p.RefreshToken(ctx, a)
		if err != nil {
			emitProviderError(err, nil, 0)
			return
		}
		if updated {
			emit(map[string]any{"refresh": a})
		}
		switch in.Op {
		case "refresh":
			emit(map[string]any{"account": a})
			return
		case "models":
			ms, err := p.Models(ctx, a)
			if err != nil {
				emitProviderError(err, nil, 0)
				return
			}
			emit(map[string]any{"models": ms, "account": a})
			return
		case "quota":
			q, err := p.Quota(ctx, a)
			if err != nil {
				if err == provider.ErrNotSupported {
					emit(map[string]any{"unsupported": true, "account": a})
					return
				}
				emitProviderError(err, nil, 0)
				return
			}
			emit(map[string]any{"quota": q, "account": a})
			return
		case "checkin":
			res, err := p.Checkin(ctx, a)
			if err != nil {
				if err == provider.ErrNotSupported {
					res = &model.CheckinResult{Info: true, Message: "该平台无每日签到"}
				} else {
					emitProviderError(err, nil, 0)
					return
				}
			}
			if res == nil {
				res = &model.CheckinResult{Message: "平台未返回签到结果"}
			}
			if in.TasksEnabled {
				if wb, ok := p.(interface {
					RunTasks(context.Context, *model.Account) (int64, string, error)
				}); ok {
					if earned, summary, err := wb.RunTasks(ctx, a); err == nil && earned > 0 {
						res.Message += "；任务中心 +" + strconv.FormatInt(earned, 10) + " 积分（" + summary + "）"
						res.CreditsEarned += earned
					}
				}
			}
			emit(map[string]any{"checkin": res, "account": a})
			return
		case "tasks":
			if wb, ok := p.(interface {
				RunTasks(context.Context, *model.Account) (int64, string, error)
			}); ok {
				earned, summary, err := wb.RunTasks(ctx, a)
				if err != nil {
					emitProviderError(err, nil, 0)
					return
				}
				emit(map[string]any{"tasks": map[string]any{"earned": earned, "summary": summary}, "account": a})
				return
			}
			emit(map[string]any{"unsupported": true, "account": a})
			return
		case "video_create":
			videoCreate(ctx, p, a, in.Body)
			return
		case "video_poll":
			videoPoll(ctx, p, a, in.Body)
			return
		case "image":
			image(ctx, p, a, in.Body)
			return
		default:
			if in.SessionKey != "" {
				ctx = provider.WithSessionKey(ctx, in.SessionKey)
			}
			chat(ctx, p, a, in.Body)
			return
		}
	default:
		emit(map[string]any{"status": 400, "error": "不支持的操作"})
		return
	}
	if a != nil && a.Provider == p.ID() && a.UID != "" {
		emit(map[string]any{"account": a})
	}
}
func seedCounters(p provider.Provider, a *model.Account, c *counters) {
	if a == nil || c == nil {
		return
	}
	switch q := p.(type) {
	case *qwen.Provider:
		q.RestoreCounters(a.UID, c.QwenUsed)
	case *doubao.Provider:
		doubao.SeedCounter(a.UID, doubao.CounterSnapshot{
			Day: c.Day, Chats: c.Chats, Images: c.Images, Videos: c.Videos, ByModel: c.ByModel,
		})
	}
}

func providerStatus(pe *provider.Error) int {
	status := 502
	if pe.Status >= 400 && pe.Status < 600 {
		status = pe.Status
	}
	switch pe.Kind {
	case provider.ErrAuth:
		status = 403
	case provider.ErrQuota, provider.ErrRate:
		status = 429
	case provider.ErrClient:
		if status == 502 {
			status = 400
		}
	case provider.ErrUpstream:
		if pe.Status < 400 || pe.Status >= 600 {
			status = 502
		}
	}
	return status
}

func emitProviderError(err error, respBody []byte, status int) {
	pe := provider.AsError(err)
	code, _ := strconv.Atoi(pe.Code)
	risk := provider.IsRiskGate(code, pe.Msg+" "+string(respBody))
	if status == 0 {
		status = pe.Status
	}
	if pe.Kind == provider.ErrNone {
		pe.Kind = provider.ErrUpstream
	}
	outStatus := providerStatus(pe)
	if status >= 400 && status < 600 && outStatus == 502 {
		outStatus = status
	}
	msg := pe.Msg
	if msg == "" {
		msg = pe.Error()
	}
	emit(map[string]any{
		"status":    outStatus,
		"error":     msg,
		"code":      pe.Code,
		"retryable": pe.Retryable || risk,
	})
}

func chat(ctx context.Context, p provider.Provider, a *model.Account, body []byte) {
	var args struct {
		Model  string `json:"model"`
		Stream bool   `json:"stream"`
	}
	if json.Unmarshal(body, &args) != nil || args.Model == "" {
		emit(map[string]any{"status": 400, "error": "无效的请求体或缺少模型"})
		return
	}
	res, err := p.ChatStream(ctx, a, args.Model, body)
	if err == nil && res != nil && res.Err != nil {
		err = res.Err
	}
	if err != nil {
		emitProviderError(err, nil, 0)
		return
	}
	if res == nil || res.Body == nil {
		emit(map[string]any{"status": 502, "error": "服务商未返回有效结果"})
		return
	}
	defer res.Body.Close()
	if res.Status >= 400 {
		emitProviderError(&provider.Error{Kind: provider.ErrUpstream, Status: res.Status, Msg: "服务商拒绝请求"}, res.RespBody, res.Status)
		return
	}
	sse := strings.HasPrefix(res.ContentType, "text/event-stream")
	if !args.Stream && sse {
		raw, _, _, err := provider.AggregateOpenAISSE(res.Body, args.Model)
		if err != nil {
			emit(map[string]any{"status": 502, "error": "聚合上游事件流失败"})
			return
		}
		emit(map[string]int{"status": 200})
		_, _ = os.Stdout.Write(raw)
		return
	}
	if args.Stream != sse {
		emit(map[string]any{"status": 502, "error": "上游响应类型与请求不匹配"})
		return
	}
	emit(map[string]int{"status": 200})
	if _, err := io.Copy(os.Stdout, res.Body); err != nil {
		os.Exit(1)
	}
}

func image(ctx context.Context, p provider.Provider, a *model.Account, body []byte) {
	var args struct {
		Model  string `json:"model"`
		Prompt string `json:"prompt"`
		Ratio  string `json:"ratio"`
		Size   string `json:"size"`
		N      int    `json:"n"`
	}
	if err := json.Unmarshal(body, &args); err != nil || strings.TrimSpace(args.Model) == "" || strings.TrimSpace(args.Prompt) == "" {
		emit(map[string]any{"status": 400, "error": "需要有效的模型名和 prompt"})
		return
	}
	ig, ok := p.(provider.ImageGenerator)
	if !ok {
		emit(map[string]any{"status": 400, "error": "该服务商不支持图片生成", "unsupported": true})
		return
	}
	ictx, cancel := context.WithTimeout(ctx, 10*time.Minute)
	defer cancel()
	res, err := ig.GenerateImage(ictx, a, strings.TrimSpace(args.Model), provider.ImageRequest{
		Prompt: args.Prompt,
		Ratio:  args.Ratio,
		Size:   args.Size,
		N:      args.N,
	})
	if err != nil {
		emitProviderError(err, nil, 0)
		return
	}
	if res == nil {
		emit(map[string]any{"status": 502, "error": "服务商未返回图片结果"})
		return
	}
	emit(map[string]any{
		"status":         200,
		"urls":           res.URLs,
		"revised_prompt": res.RevisedPrompt,
	})
}

func login(ctx context.Context, p provider.Provider, id, mode string) *model.Account {
	var sess *model.LoginSession
	var err error
	base := ""
	var listener net.Listener
	if id == "trae" || id == "trae-legacy" || id == "doubao" {
		listener, err = net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			return nil
		}
		defer listener.Close()
		var nonce [24]byte
		if _, err = rand.Read(nonce[:]); err != nil {
			return nil
		}
		path := "/" + hex.EncodeToString(nonce[:])
		base = "http://" + listener.Addr().String() + path
		mux := http.NewServeMux()
		if t, ok := p.(*trae.Provider); ok {
			loginMode := "doubao"
			if id == "trae-legacy" {
				loginMode = "legacy"
			}
			if mode == "legacy" || mode == "doubao" {
				loginMode = mode
			}
			sess, err = t.StartLoginWithMode(ctx, base, loginMode)
			mux.HandleFunc("GET "+path+"/authorize", func(w http.ResponseWriter, r *http.Request) {
				q := r.URL.Query()
				// Never let a callback select the token exchange host.
				q.Del("host")
				if !validTrace(q, sess.ID) {
					http.Error(w, "Invalid state", 400)
					return
				}
				if _, e := t.HandleCallback(q); e != nil {
					http.Error(w, "Authorization failed", 400)
					return
				}
				io.WriteString(w, "请返回模型港查看授权结果。")
			})
		} else {
			sess, err = p.StartLogin(ctx, base)
			mux.HandleFunc("GET "+path+"/doubao/qrlogin", func(w http.ResponseWriter, r *http.Request) {
				if r.URL.Query().Get("sid") != sess.ID {
					http.NotFound(w, r)
					return
				}
				img, remote, ok := p.(*doubao.Provider).QRLoginImage(sess.ID)
				if !ok {
					http.NotFound(w, r)
					return
				}
				if len(img) == 0 {
					u, e := url.Parse(remote)
					if e != nil || u.Scheme != "https" || u.User != nil || !(u.Hostname() == "www.doubao.com" || strings.HasSuffix(u.Hostname(), ".byteimg.com") || strings.HasSuffix(u.Hostname(), ".doubao.com")) {
						http.Error(w, "QR unavailable", 502)
						return
					}
					http.Redirect(w, r, u.String(), http.StatusFound)
					return
				}
				kind := http.DetectContentType(img)
				if !strings.HasPrefix(kind, "image/") {
					http.Error(w, "QR unavailable", 502)
					return
				}
				w.Header().Set("Content-Type", kind)
				w.Header().Set("Refresh", "8")
				w.Write(img)
			})
		}
		if err != nil || sess == nil {
			return nil
		}
		srv := &http.Server{ReadHeaderTimeout: 5 * time.Second, Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.Host != listener.Addr().String() {
				http.NotFound(w, r)
				return
			}
			w.Header().Set("Cache-Control", "no-store")
			w.Header().Set("Content-Security-Policy", "default-src 'none'; frame-ancestors 'none'")
			w.Header().Set("Referrer-Policy", "no-referrer")
			mux.ServeHTTP(w, r)
		})}
		go srv.Serve(listener)
		defer srv.Close()
	} else {
		sess, err = p.StartLogin(ctx, base)
	}
	if err != nil || sess == nil {
		return nil
	}
	emit(map[string]string{"url": sess.URL, "user_code": sess.UserCode})
	for {
		select {
		case <-ctx.Done():
			return nil
		case <-time.After(3 * time.Second):
		}
		res, e := p.PollLogin(ctx, sess)
		if e != nil || res == nil || res.Status == model.LoginFailed {
			return nil
		}
		if res.Status == model.LoginDone {
			return res.Account
		}
	}
}

func videoCreate(ctx context.Context, p provider.Provider, a *model.Account, body []byte) {
	var args struct {
		Model    string `json:"model"`
		Prompt   string `json:"prompt"`
		Ratio    string `json:"ratio"`
		Duration int    `json:"duration"`
	}
	if err := json.Unmarshal(body, &args); err != nil || strings.TrimSpace(args.Model) == "" || strings.TrimSpace(args.Prompt) == "" {
		emit(map[string]any{"status": 400, "error": "需要有效的模型名和 prompt"})
		return
	}
	vg, ok := p.(provider.VideoGenerator)
	if !ok {
		emit(map[string]any{"status": 400, "error": "该服务商不支持视频生成", "unsupported": true})
		return
	}
	vctx, cancel := context.WithTimeout(ctx, 90*time.Second)
	defer cancel()
	h, err := vg.CreateVideoTask(vctx, a, strings.TrimSpace(args.Model), provider.VideoRequest{
		Prompt: args.Prompt, Ratio: args.Ratio, Duration: args.Duration,
	})
	if err != nil {
		emitProviderError(err, nil, 0)
		return
	}
	emit(map[string]any{"status": 200, "handle": h, "account": a})
}

func videoPoll(ctx context.Context, p provider.Provider, a *model.Account, body []byte) {
	var h provider.VideoTaskHandle
	if json.Unmarshal(body, &h) != nil || h.ConversationID == "" {
		emit(map[string]any{"status": 400, "error": "无效的视频任务句柄"})
		return
	}
	vg, ok := p.(provider.VideoGenerator)
	if !ok {
		emit(map[string]any{"status": 400, "error": "该服务商不支持视频生成", "unsupported": true})
		return
	}
	pctx, cancel := context.WithTimeout(ctx, 90*time.Second)
	defer cancel()
	st, err := vg.PollVideoTask(pctx, a, &h)
	if err != nil {
		emitProviderError(err, nil, 0)
		return
	}
	emit(map[string]any{"status": 200, "task_status": st, "handle": &h, "account": a})
}

func validTrace(q url.Values, expected string) bool {
	values := append(q["login_trace_id"], q["loginTraceID"]...)
	return expected != "" && len(values) == 1 && values[0] == expected
}
