use std::path::PathBuf;

use crate::upkeep::domain::installation::Remaining;
use crate::upkeep::domain::ports::{UninstallFinish, UninstallSteps, UpkeepClock};

/// 停止と送信にかける長さの上限
const SEND_LIMIT_MS: i64 = 120_000;
const WAIT_MS: i64 = 200;
/// 通信の途中のものが終わるのを待つ長さの上限
const COMMUNICATION_LIMIT_MS: i64 = 120_000;
/// 通信の後始末が終わるまで、保存先を消せないことがある
const DELETE_TRIES: u32 = 20;
const DELETE_INTERVAL_MS: i64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Keep,
    Delete,
    Cancel,
}

impl Choice {
    /// 保存先のフォルダーごと削除してよいか
    pub fn deletes_data_folder(self) -> bool {
        self == Self::Delete
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prepared {
    /// 残りが無いので、確認せずに削除を終えた
    Uninstalled,
    /// 利用者が選ぶまで、何も削除していない
    MustAsk(Remaining),
}

/// 記録と収集を停止し、送れるものを最長 2 分まで送る。残りが無ければ、すべて削除する。
pub fn begin(steps: &dyn UninstallSteps, clock: &dyn UpkeepClock) -> Result<Prepared, String> {
    let limit = clock.elapsed_ms() + SEND_LIMIT_MS;
    steps.stop_sources();
    while clock.elapsed_ms() < limit {
        steps.advance();
        // 資料と通知は件数に出ないので、残りの件数ではなく、送れるものがあるかで決める
        if steps.is_handed_over() && !can_send_more(steps) {
            break;
        }
        steps.wait(WAIT_MS);
    }
    let remaining = steps.remaining();
    if remaining.is_empty() {
        delete(steps, clock, Choice::Delete)?;
        Ok(Prepared::Uninstalled)
    } else {
        Ok(Prepared::MustAsk(remaining))
    }
}

/// 待てば、まだ送れるものがある
fn can_send_more(steps: &dyn UninstallSteps) -> bool {
    steps.is_communicating() || (steps.is_online() && steps.waiting_to_send() > 0)
}

/// 利用者の選択に従う。アンインストールしたら真を返す。
pub fn decide(steps: &dyn UninstallSteps, clock: &dyn UpkeepClock, choice: Choice) -> Result<bool, String> {
    if choice == Choice::Cancel {
        // 通信が終わらないと保存データが閉じず、次に起動するアプリが開けない
        wait_for_communication(steps, clock);
        steps.resume_sources();
        return Ok(false);
    }
    delete(steps, clock, choice)?;
    Ok(true)
}

fn wait_for_communication(steps: &dyn UninstallSteps, clock: &dyn UpkeepClock) {
    let limit = clock.elapsed_ms() + COMMUNICATION_LIMIT_MS;
    while steps.is_communicating() && clock.elapsed_ms() < limit {
        steps.wait(WAIT_MS);
    }
}

/// 途中で失敗したら、設定の無いまま記録を始めないように、起動し直さずに、もう一度行ってもらう。
fn delete(steps: &dyn UninstallSteps, clock: &dyn UpkeepClock, choice: Choice) -> Result<(), String> {
    delete_all(steps, clock, choice).map_err(try_again)
}

fn try_again(e: String) -> String {
    format!("途中までしか削除できませんでした。もう一度、アンインストールしてください。{e}")
}

fn delete_all(steps: &dyn UninstallSteps, clock: &dyn UpkeepClock, choice: Choice) -> Result<(), String> {
    wait_for_communication(steps, clock);
    // 残すのは、送れていないものと、再インストールの後に送るために要る情報だけ
    let keep = choice == Choice::Keep;
    // PC の ID は、続きを送るときだけ要る。残すと、送るものが無いのに別の PC の鍵を断ってしまう
    let keep_device_id = keep && steps.remaining().has_unsent();
    steps.delete_shipments(keep)?;
    steps.delete_results(keep)?;
    steps.delete_collection()?;
    steps.delete_recording_settings()?;
    steps.delete_connection(keep_device_id)?;
    steps.delete_work_folders()?;
    steps.delete_update()
}

/// アプリの保存データを閉じた後に呼ぶ。登録は、失敗したときに Windows の設定からやり直せるように、最後に削除する。
/// 名前を変えた実行ファイルの場所を返す。
pub fn finish(steps: &dyn UninstallFinish, choice: Choice) -> Result<PathBuf, String> {
    let mut tries = 1;
    while choice.deletes_data_folder() {
        match steps.delete_data_folder() {
            Ok(()) => break,
            Err(e) if tries >= DELETE_TRIES => return Err(try_again(format!("保存先を削除できませんでした。{e}"))),
            Err(_) => steps.wait(DELETE_INTERVAL_MS),
        }
        tries += 1;
    }
    let retired = steps.retire_program().map_err(try_again)?;
    if let Err(e) = steps.unregister() {
        // 登録が残っているので、そこから起動できるように戻す
        steps.restore_program(&retired);
        return Err(try_again(e));
    }
    Ok(retired)
}

pub fn question_text(remaining: Remaining, folder: &str) -> String {
    let mut text = format!("サーバーに反映されていないものが残っています：{}。", remaining.text());
    if remaining.has_unsent() {
        text += "\n残すと、もう一度インストールして同じ PC の鍵を登録するまで送られません。";
    }
    if remaining.rejected_changes > 0 {
        text += "\n反映されなかった変更は、残すと、もう一度インストールしたときに内容を確認できます。";
    }
    format!("{text}\n保存先：{folder}")
}
